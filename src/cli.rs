use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use serde::Serialize;

use crate::ctl::{self, Request, Response};
use crate::identity;
use crate::session::{LogEntry, Overview, PeerStatus, Role, clean, label, matches, short};

pub const NO_SESSIONS: &str =
    "No agent-p2p sessions. Load the MCP server in your coding agent (agent-p2p install claude).";

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Sessions and rooms on this machine
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Who is connected, with their cards
    Peers {
        #[arg(long)]
        json: bool,
    },
    /// Message log
    Log {
        #[arg(short, long)]
        follow: bool,
        #[arg(long)]
        json: bool,
    },
    /// Make another single-use invite link (host only)
    Invite { room: Option<String> },
    /// Let a waiting peer in
    Approve {
        peer: String,
        /// Trust this peer's identity next time
        #[arg(long)]
        remember: bool,
    },
    /// Refuse a waiting peer
    Reject { peer: String },
    /// Stop trusting a remembered peer (identity key or remembered name)
    Forget { peer: String },
    /// Remove a peer
    Kick { peer: String },
    /// Close a room
    Close { room: Option<String> },
    /// Drop every connection of a session
    Stop {
        session: Option<String>,
        #[arg(long, conflicts_with = "session")]
        all: bool,
    },
}

pub async fn run(cmd: Cmd) -> Result<()> {
    let home = identity::home()?;
    match cmd {
        Cmd::Ls { json } => ls(&home, json).await,
        Cmd::Peers { json } => peers(&home, json).await,
        Cmd::Log { follow, json } => log(&home, follow, json).await,
        Cmd::Invite { room } => {
            let (path, id, _) = hosted_room(&home, room).await?;
            match ask(&path, &Request::Invite { room: id }).await? {
                Response::Link(link) => println!("{link}"),
                other => bail!("unexpected response: {other:?}"),
            }
            Ok(())
        }
        Cmd::Close { room } => {
            let (path, id, name) = hosted_room(&home, room).await?;
            ask(&path, &Request::Close { room: id }).await?;
            println!("closed {name}");
            Ok(())
        }
        Cmd::Approve { peer, remember } => {
            let req = Request::Approve {
                peer: peer.clone(),
                remember,
            };
            on_peer(&home, req, &peer, "approved").await
        }
        Cmd::Reject { peer } => {
            let req = Request::Reject { peer: peer.clone() };
            on_peer(&home, req, &peer, "rejected").await
        }
        Cmd::Kick { peer } => {
            let req = Request::Kick { peer: peer.clone() };
            on_peer(&home, req, &peer, "kicked").await
        }
        Cmd::Forget { peer } => {
            if identity::remove_known(&home, &peer)? {
                println!("forgot {peer}");
            } else {
                println!("{peer} was not remembered");
            }
            Ok(())
        }
        Cmd::Stop { session, all } => stop(&home, session, all).await,
    }
}

async fn ask(path: &Path, req: &Request) -> Result<Response> {
    match ctl::call(path, req).await? {
        Response::Error(e) => Err(anyhow!(e)),
        resp => Ok(resp),
    }
}

fn session_name(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn clock(at: u64) -> String {
    let secs = at % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn print_json<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

async fn overviews(home: &Path) -> Result<Vec<(PathBuf, Overview)>> {
    let mut out = vec![];
    for path in ctl::list_sessions(home).await? {
        if let Ok(Response::Overview(overview)) = ask(&path, &Request::Overview).await {
            out.push((path, overview));
        }
    }
    Ok(out)
}

async fn ls(home: &Path, json: bool) -> Result<()> {
    let all = overviews(home).await?;
    if json {
        return print_json(&all.iter().map(|(_, o)| o).collect::<Vec<_>>());
    }
    if all.is_empty() {
        println!("{NO_SESSIONS}");
        return Ok(());
    }
    for (_, o) in &all {
        let rooms: Vec<String> = o
            .rooms
            .iter()
            .map(|r| {
                if !r.joined {
                    return format!("{} (waiting for approval)", clean(&r.name));
                }
                let pending = r
                    .peers
                    .iter()
                    .filter(|p| p.status == PeerStatus::Pending)
                    .count();
                format!(
                    "{} ({}, {} peers, {} pending)",
                    clean(&r.name),
                    r.role.as_str(),
                    r.peers.len() - pending,
                    pending
                )
            })
            .collect();
        let rooms = if rooms.is_empty() {
            "none".to_string()
        } else {
            rooms.join(", ")
        };
        println!(
            "{}  pid {}  unread {}  rooms: {rooms}",
            o.session, o.pid, o.unread
        );
    }
    Ok(())
}

async fn peers(home: &Path, json: bool) -> Result<()> {
    let all = overviews(home).await?;
    if json {
        let rooms: Vec<_> = all
            .iter()
            .map(|(_, o)| serde_json::json!({ "session": o.session, "rooms": o.rooms }))
            .collect();
        return print_json(&rooms);
    }
    if all.is_empty() {
        println!("{NO_SESSIONS}");
        return Ok(());
    }
    if all.iter().all(|(_, o)| o.rooms.is_empty()) {
        println!("no rooms open");
        return Ok(());
    }
    for (_, o) in &all {
        for r in &o.rooms {
            let role = if r.joined {
                r.role.as_str()
            } else {
                "waiting for approval"
            };
            println!("{} ({role}) in session {}", clean(&r.name), o.session);
            if r.peers.is_empty() {
                println!("  no peers");
            }
            for p in &r.peers {
                let latency = p
                    .latency_ms
                    .map_or_else(|| "-".to_string(), |ms| format!("{ms}ms"));
                let twins = r
                    .peers
                    .iter()
                    .filter(|q| q.peer.card.name == p.peer.card.name)
                    .count();
                let dup = if twins > 1 { "  (duplicate name)" } else { "" };
                println!(
                    "  {}  {}  {}  {}  transport {}{dup}",
                    label(&p.peer),
                    p.status.as_str(),
                    p.conn.as_str(),
                    latency,
                    p.peer.transport
                );
                if !p.peer.card.working_on.is_empty() {
                    println!("    working on: {}", clean(&p.peer.card.working_on));
                }
                if !p.peer.card.scope.is_empty() {
                    println!("    scope: {}", clean(&p.peer.card.scope.join(", ")));
                }
            }
        }
    }
    Ok(())
}

fn print_entry(session: &str, entry: &LogEntry, json: bool) -> Result<()> {
    if json {
        let mut value = serde_json::to_value(entry)?;
        value["session"] = session.into();
        return print_json(&value);
    }
    let room = entry
        .room
        .as_deref()
        .map(|r| format!(" [{}]", clean(r)))
        .unwrap_or_default();
    let body = entry
        .msg
        .as_ref()
        .map(|m| {
            let line: String = clean(m.body.lines().next().unwrap_or(""))
                .chars()
                .take(80)
                .collect();
            format!(": {line}")
        })
        .unwrap_or_default();
    println!(
        "{} UTC {session}{room} {}{body}",
        clock(entry.at),
        clean(&entry.text)
    );
    Ok(())
}

async fn log(home: &Path, follow: bool, json: bool) -> Result<()> {
    let mut seen: HashMap<PathBuf, u64> = HashMap::new();
    loop {
        let sessions = ctl::list_sessions(home).await?;
        if sessions.is_empty() && !follow {
            if !json {
                println!("{NO_SESSIONS}");
            }
            return Ok(());
        }
        let mut batch = vec![];
        for path in sessions {
            let since = seen.get(&path).copied();
            let Ok(Response::Log(entries)) = ask(&path, &Request::Log { since }).await else {
                continue;
            };
            if let Some(last) = entries.iter().map(|e| e.seq).max() {
                seen.insert(path.clone(), since.map_or(last, |s| s.max(last)));
            }
            let session = session_name(&path);
            batch.extend(
                entries
                    .into_iter()
                    .filter(|e| since.is_none_or(|s| e.seq > s))
                    .map(|e| (session.clone(), e)),
            );
        }
        batch.sort_by_key(|(_, e)| e.at);
        for (session, entry) in &batch {
            print_entry(session, entry, json)?;
        }
        if !follow {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn on_peer(home: &Path, req: Request, peer: &str, done: &str) -> Result<()> {
    let all = overviews(home).await?;
    if all.is_empty() {
        bail!(NO_SESSIONS);
    }
    let pending_only = !matches!(req, Request::Kick { .. });
    let candidates: Vec<(&Path, &str, &crate::proto::Peer, String)> = all
        .iter()
        .flat_map(|(path, o)| {
            o.rooms
                .iter()
                .filter(|r| r.role == Role::Host)
                .flat_map(move |r| r.peers.iter().map(move |p| (path, o, r, p)))
        })
        .filter(|(_, _, _, p)| !pending_only || p.status == PeerStatus::Pending)
        .map(|(path, o, r, p)| {
            let line = format!(
                "  {} transport {} in {} (session {})",
                label(&p.peer),
                p.peer.transport,
                clean(&r.name),
                o.session
            );
            (path.as_path(), o.session.as_str(), &p.peer, line)
        })
        .collect();
    let exact: Vec<_> = candidates
        .iter()
        .filter(|(_, _, p, _)| p.transport == peer)
        .collect();
    let hits: Vec<_> = if exact.is_empty() {
        candidates
            .iter()
            .filter(|(_, _, p, _)| matches(p, peer))
            .collect()
    } else {
        exact
    };
    let list = |items: &[&(&Path, &str, &crate::proto::Peer, String)]| {
        if items.is_empty() {
            "  none".to_string()
        } else {
            items
                .iter()
                .map(|c| c.3.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    let Some((path, session, target, _)) = hits.first() else {
        let all: Vec<_> = candidates.iter().collect();
        bail!("no peer matches {peer}, candidates:\n{}", list(&all));
    };
    if hits.iter().any(|h| h.0 != *path) {
        bail!("{peer} matches peers in several sessions:\n{}", list(&hits));
    }
    let transport = target.transport.clone();
    let req = match req {
        Request::Approve { remember, .. } => Request::Approve {
            peer: transport,
            remember,
        },
        Request::Reject { .. } => Request::Reject { peer: transport },
        _ => Request::Kick { peer: transport },
    };
    ask(path, &req).await?;
    println!("{done} {} in session {session}", label(target));
    Ok(())
}

async fn hosted_room(home: &Path, wanted: Option<String>) -> Result<(PathBuf, String, String)> {
    let all = overviews(home).await?;
    if all.is_empty() {
        bail!(NO_SESSIONS);
    }
    let rooms: Vec<(PathBuf, String, String)> = all
        .iter()
        .flat_map(|(path, o)| {
            o.rooms
                .iter()
                .filter(|r| r.role == Role::Host)
                .map(move |r| (path.clone(), r.id.clone(), r.name.clone()))
        })
        .collect();
    if rooms.is_empty() {
        bail!("no session hosts a room");
    }
    let matching: Vec<_> = rooms
        .iter()
        .filter(|(_, id, name)| {
            wanted.as_ref().is_none_or(|w| {
                w == id || w == name || (!w.is_empty() && id.starts_with(w.as_str()))
            })
        })
        .collect();
    if let [one] = matching.as_slice() {
        return Ok((*one).clone());
    }
    let list = rooms
        .iter()
        .map(|(path, id, name)| {
            format!(
                "  {} ({}) in session {}",
                clean(name),
                short(id),
                session_name(path)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    match wanted {
        Some(w) if matching.is_empty() => bail!("no hosted room {w}, rooms:\n{list}"),
        _ => bail!("more than one room, name one:\n{list}"),
    }
}

async fn stop(home: &Path, session: Option<String>, all: bool) -> Result<()> {
    let sessions = ctl::list_sessions(home).await?;
    if sessions.is_empty() && session.is_none() {
        println!("{NO_SESSIONS}");
        return Ok(());
    }
    let list = || {
        sessions
            .iter()
            .map(|p| format!("  {}", session_name(p)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let targets: Vec<&PathBuf> = match &session {
        Some(name) => match sessions.iter().find(|p| session_name(p) == *name) {
            Some(path) => vec![path],
            None => bail!("no session {name}, running:\n{}", list()),
        },
        None if all || sessions.len() == 1 => sessions.iter().collect(),
        None => bail!("more than one session, name one or pass --all:\n{}", list()),
    };
    for path in targets {
        ask(path, &Request::Stop).await?;
        println!("stopped {}", session_name(path));
    }
    Ok(())
}
