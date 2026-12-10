use std::collections::HashMap;
use std::io::{IsTerminal, Read};
use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::ctl::{self, Request, Response};
use crate::identity;
use crate::mcp::wrap_messages;

const MAX_MESSAGES: usize = 20;
const MAX_BYTES: usize = 32 * 1024;

pub async fn run() -> Result<()> {
    if let Ok(Some(out)) = unread_output().await {
        println!("{out}");
    }
    Ok(())
}

async fn unread_output() -> Result<Option<String>> {
    let event = hook_event();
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
    let unread = sessions
        .iter()
        .find(|(_, _, s)| s == path)
        .map_or(0, |(_, n, _)| *n);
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
    Ok(Some(match event {
        Some(event) => serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": event,
                "additionalContext": text,
            }
        })
        .to_string(),
        None => text,
    }))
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
