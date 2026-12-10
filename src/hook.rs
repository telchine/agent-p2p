use std::io::{IsTerminal, Read};
use std::process::Command;

use anyhow::Result;

use crate::ctl::{self, Request, Response};
use crate::identity;
use crate::mcp::wrap_messages;

pub async fn run() -> Result<()> {
    if let Ok(Some(out)) = unread_output().await {
        println!("{out}");
    }
    Ok(())
}

async fn unread_output() -> Result<Option<String>> {
    let event = hook_event();
    let home = identity::home()?;
    let mut sessions = Vec::new();
    for path in ctl::list_sessions(&home).await? {
        if let Ok(Response::Overview(o)) = ctl::call(&path, &Request::Overview).await
            && let Some(parent) = parent_pid(o.pid)
        {
            sessions.push((parent, path));
        }
    }
    let Some(path) = ancestors()
        .into_iter()
        .find_map(|pid| sessions.iter().find(|(p, _)| *p == pid).map(|(_, s)| s))
    else {
        return Ok(None);
    };
    let Response::Unread(msgs) = ctl::call(path, &Request::Unread).await? else {
        return Ok(None);
    };
    if msgs.is_empty() {
        return Ok(None);
    }
    let text = wrap_messages(&msgs);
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

fn parent_pid(pid: u32) -> Option<u32> {
    let out = Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn ancestors() -> Vec<u32> {
    let mut chain = Vec::new();
    let mut pid = std::process::id();
    while chain.len() < 64 {
        match parent_pid(pid) {
            Some(parent) if parent > 1 => {
                chain.push(parent);
                pid = parent;
            }
            _ => break,
        }
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ancestors_include_parent() {
        let chain = ancestors();
        assert_eq!(chain.first().copied(), parent_pid(std::process::id()));
    }
}
