use std::collections::HashMap;
use std::fs;
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::ctl::{self, Request, Response};
use crate::identity;
use crate::mcp::wrap_messages;

const MAX_MESSAGES: usize = 20;
const MAX_BYTES: usize = 32 * 1024;

pub const WAIT_SECS: u64 = 86_400;
const POLL: Duration = Duration::from_secs(1);

pub async fn run(wait: bool) -> Result<()> {
    let event = hook_event();
    let print_mode = std::env::var("CLAUDE_CODE_ENTRYPOINT").is_ok_and(|e| e.starts_with("sdk"));
    if wait && print_mode {
        return Ok(());
    }
    let Ok(Some((path, unread))) = find_session().await else {
        return Ok(());
    };
    if wait {
        let deadline = Instant::now() + Duration::from_secs(WAIT_SECS - 60);
        if let Some(text) = wait_for(&path, std::process::id(), deadline, POLL).await {
            eprintln!("{text}");
            std::process::exit(2);
        }
        return Ok(());
    }
    let Ok(Some(text)) = drain(&path, unread).await else {
        return Ok(());
    };
    match event {
        Some(event) => println!(
            "{}",
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": event,
                    "additionalContext": text,
                }
            })
        ),
        None => println!("{text}"),
    }
    Ok(())
}

async fn find_session() -> Result<Option<(PathBuf, usize)>> {
    let home = identity::home()?;
    let procs = processes();
    let mut sessions = Vec::new();
    for path in ctl::list_sessions(&home).await? {
        if let Ok(Response::Overview(o)) = ctl::call(&path, &Request::Overview).await
            && let Some((parent, _)) = procs.get(&o.pid)
        {
            sessions.push((*parent, o.unread, path));
        }
    }
    let parents: Vec<(u32, &Path)> = sessions.iter().map(|(p, _, s)| (*p, s.as_path())).collect();
    let Some(path) = pick_session(&ancestors(&procs), &parents) else {
        return Ok(None);
    };
    Ok(sessions
        .iter()
        .find(|(_, _, s)| s == path)
        .map(|(_, n, s)| (s.clone(), *n)))
}

async fn drain(path: &Path, unread: usize) -> Result<Option<String>> {
    let req = Request::Unread {
        max: MAX_MESSAGES,
        max_bytes: MAX_BYTES,
    };
    let Response::Unread(msgs) = ctl::call(path, &req).await? else {
        return Ok(None);
    };
    if msgs.is_empty() {
        return Ok(None);
    }
    let mut text = wrap_messages(&msgs);
    let more = unread.saturating_sub(msgs.len());
    if more > 0 {
        text.push_str(&format!("\n{more} more unread, call p2p_inbox."));
    }
    Ok(Some(text))
}

async fn wait_for(sock: &Path, me: u32, deadline: Instant, every: Duration) -> Option<String> {
    let lock = sock.with_extension("wait");
    let me = me.to_string();
    fs::write(&lock, &me).ok()?;
    let text = loop {
        if fs::read_to_string(&lock).ok() != Some(me.clone()) {
            return None;
        }
        if Instant::now() >= deadline {
            break None;
        }
        match ctl::call(sock, &Request::Overview).await {
            Ok(Response::Overview(o)) if o.unread > 0 => {
                if let Ok(Some(text)) = drain(sock, o.unread).await {
                    break Some(text);
                }
            }
            Ok(Response::Overview(_)) => {}
            _ => break None,
        }
        tokio::time::sleep(every).await;
    };
    if fs::read_to_string(&lock).ok() == Some(me) {
        let _ = fs::remove_file(&lock);
    }
    text
}

fn hook_event() -> Option<String> {
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    let mut input = String::new();
    stdin.read_to_string(&mut input).ok()?;
    let value: serde_json::Value = serde_json::from_str(&input).ok()?;
    Some(value.get("hook_event_name")?.as_str()?.to_string())
}

fn processes() -> HashMap<u32, (u32, String)> {
    let Ok(out) = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,comm="])
        .output()
    else {
        return HashMap::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            let ppid = parts.next()?.parse().ok()?;
            let comm = parts.collect::<Vec<_>>().join(" ");
            Some((pid, (ppid, comm)))
        })
        .collect()
}

fn ancestors(procs: &HashMap<u32, (u32, String)>) -> Vec<(u32, String)> {
    let mut chain = Vec::new();
    let mut pid = std::process::id();
    while let Some((parent, _)) = procs.get(&pid)
        && *parent > 1
        && chain.len() < 64
    {
        let comm = procs
            .get(parent)
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        chain.push((*parent, comm));
        pid = *parent;
    }
    chain
}

fn is_agent(comm: &str) -> bool {
    let name = Path::new(comm)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    matches!(name.as_str(), "claude" | "codex")
}

fn pick_session<'a>(ancestors: &[(u32, String)], sessions: &[(u32, &'a Path)]) -> Option<&'a Path> {
    for (pid, comm) in ancestors {
        let hits: Vec<&Path> = sessions
            .iter()
            .filter(|(parent, _)| parent == pid)
            .map(|(_, s)| *s)
            .collect();
        match hits.as_slice() {
            [one] => return Some(one),
            [] if !is_agent(comm) => continue,
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ancestors_start_at_parent() {
        let procs = processes();
        let chain = ancestors(&procs);
        assert_eq!(
            chain.first().map(|(p, _)| *p),
            procs.get(&std::process::id()).map(|(p, _)| *p)
        );
    }

    #[tokio::test]
    async fn newest_waiter_supersedes_and_drains_once() {
        use crate::proto::{Msg, MsgKind};
        use crate::session::Overview;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let home = std::env::temp_dir().join(&crate::proto::random_token()[..12]);
        identity::private_dir(&ctl::run_dir(&home)).unwrap();
        let sock = ctl::socket_path(&home, "s");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let unread = Arc::new(AtomicUsize::new(0));
        let server = unread.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let unread = server.clone();
                tokio::spawn(ctl::serve_conn(stream, move |req| {
                    let unread = unread.clone();
                    async move {
                        match req {
                            Request::Overview => Response::Overview(Overview {
                                session: "s".into(),
                                pid: 1,
                                identity: String::new(),
                                transport: String::new(),
                                rooms: vec![],
                                unread: unread.load(Ordering::SeqCst),
                                name: String::new(),
                                cwd: String::new(),
                            }),
                            _ => {
                                let n = unread.swap(0, Ordering::SeqCst);
                                Response::Unread(
                                    (0..n)
                                        .map(|i| Msg {
                                            id: format!("m{i}"),
                                            room: "r".into(),
                                            from: "bob".into(),
                                            to: None,
                                            kind: MsgKind::Question,
                                            body: "ping".into(),
                                            links: vec![],
                                            reply_to: None,
                                        })
                                        .collect(),
                                )
                            }
                        }
                    }
                }));
            }
        });

        let tick = Duration::from_millis(20);
        let later = Instant::now() + Duration::from_secs(10);
        let old = tokio::spawn({
            let sock = sock.clone();
            async move { wait_for(&sock, 1, later, tick).await }
        });
        tokio::time::sleep(tick * 3).await;
        let new = tokio::spawn({
            let sock = sock.clone();
            async move { wait_for(&sock, 2, later, tick).await }
        });
        assert_eq!(old.await.unwrap(), None);
        unread.store(2, Ordering::SeqCst);
        let text = new.await.unwrap().unwrap();
        assert_eq!(text.matches("<peer-message").count(), 2);
        assert!(!sock.with_extension("wait").exists());
        assert_eq!(wait_for(&sock, 3, Instant::now(), tick).await, None);

        task.abort();
        let _ = fs::remove_file(&sock);
        assert_eq!(
            wait_for(&sock, 4, later, tick).await,
            None,
            "a gone session ends the wait"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn picks_only_the_nearest_agent() {
        let (mine, outer) = (Path::new("mine.sock"), Path::new("outer.sock"));
        let chain = |names: &[(u32, &str)]| -> Vec<(u32, String)> {
            names.iter().map(|(p, c)| (*p, c.to_string())).collect()
        };
        let nested = chain(&[(30, "sh"), (20, "/usr/bin/claude"), (10, "claude")]);
        assert_eq!(pick_session(&nested, &[(10, outer)]), None);
        assert_eq!(
            pick_session(&nested, &[(20, mine), (10, outer)]),
            Some(mine)
        );
        let plain = chain(&[(30, "sh"), (20, "node")]);
        assert_eq!(pick_session(&plain, &[(20, mine)]), Some(mine));
        assert_eq!(pick_session(&plain, &[(20, mine), (20, outer)]), None);
    }
}
