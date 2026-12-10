use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::proto::Msg;
use crate::session::{LogEntry, Overview, Session};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Overview,
    Log { since: Option<u64> },
    Approve { peer: String, remember: bool },
    Reject { peer: String },
    Kick { peer: String },
    Close { room: String },
    Stop,
    Invite { room: String },
    Unread,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Ok,
    Error(String),
    Overview(Overview),
    Log(Vec<LogEntry>),
    Link(String),
    Unread(Vec<Msg>),
}

pub fn run_dir(home: &Path) -> PathBuf {
    home.join("run")
}

pub fn socket_path(home: &Path, session: &str) -> PathBuf {
    run_dir(home).join(format!("{session}.sock"))
}

pub async fn serve(_session: Arc<Session>) -> Result<()> {
    todo!()
}

pub async fn list_sessions(_home: &Path) -> Result<Vec<PathBuf>> {
    todo!()
}

pub async fn call(_path: &Path, _req: &Request) -> Result<Response> {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shape() {
        let req = Request::Approve {
            peer: "alice".into(),
            remember: true,
        };
        let line = serde_json::to_string(&req).unwrap();
        assert_eq!(line, r#"{"approve":{"peer":"alice","remember":true}}"#);
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), req);
        assert_eq!(serde_json::to_string(&Request::Stop).unwrap(), r#""stop""#);
        assert_eq!(
            serde_json::to_string(&Response::Error("x".into())).unwrap(),
            r#"{"error":"x"}"#
        );
    }
}
