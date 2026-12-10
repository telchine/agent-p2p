use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, RelayConfig, RelayMode, RelayUrl, SecretKey};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::proto::{ALPN, Card, Frame, Link, Msg, MsgKind, Peer};

pub const INVITE_TTL: Duration = Duration::from_secs(30 * 60);
pub const RATE_LIMIT: usize = 10;
pub const RATE_WINDOW: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone)]
pub struct RelayOpts {
    pub url: RelayUrl,
    pub token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Host,
    Member,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerStatus {
    Pending,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnType {
    Direct,
    Relay,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Overview {
    pub session: String,
    pub pid: u32,
    pub identity: String,
    pub transport: String,
    pub rooms: Vec<RoomView>,
    pub unread: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomView {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub peers: Vec<PeerView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerView {
    pub peer: Peer,
    pub status: PeerStatus,
    pub conn: ConnType,
    pub latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub seq: u64,
    pub at: u64,
    pub room: Option<String>,
    pub text: String,
    pub msg: Option<Msg>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JoinState {
    Pending,
    Joined {
        room_name: String,
        members: Vec<Peer>,
    },
    Rejected {
        reason: String,
    },
}

#[allow(dead_code)]
pub struct Session {
    id: String,
    socket: PathBuf,
    home: PathBuf,
    identity: SecretKey,
    endpoint: Endpoint,
    relay: Option<RelayOpts>,
    state: Mutex<State>,
}

#[allow(dead_code)]
#[derive(Default)]
struct State {
    rooms: HashMap<String, Room>,
    unread: VecDeque<Msg>,
    log: Vec<LogEntry>,
    next_seq: u64,
    sent: HashMap<String, VecDeque<Instant>>,
}

#[allow(dead_code)]
struct Room {
    id: String,
    name: String,
    role: Role,
    card: Card,
    invites: HashMap<String, Invite>,
    members: HashMap<String, Member>,
    uplink: Option<PeerLink>,
}

#[allow(dead_code)]
struct Invite {
    secret: String,
    expires: u64,
}

#[allow(dead_code)]
struct Member {
    peer: Peer,
    status: PeerStatus,
    link: Option<PeerLink>,
    pending_since: Option<Instant>,
}

#[allow(dead_code)]
struct PeerLink {
    conn: Connection,
    tx: mpsc::UnboundedSender<Frame>,
}

pub async fn bind_endpoint(relay: Option<&RelayOpts>) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::N0).alpns(vec![ALPN.to_vec()]);
    if let Some(relay) = relay {
        let mut config = RelayConfig::from(relay.url.clone());
        if let Some(token) = &relay.token {
            config = config.with_auth_token(token.clone());
        }
        builder = builder.relay_mode(RelayMode::Custom(config.into()));
    }
    Ok(builder.bind().await?)
}

pub fn conn_info(conn: &Connection) -> (ConnType, Option<u64>) {
    let paths = conn.paths();
    let Some(path) = paths.iter().find(|p| p.is_selected()) else {
        return (ConnType::Unknown, None);
    };
    let kind = if path.is_relay() {
        ConnType::Relay
    } else if path.is_ip() {
        ConnType::Direct
    } else {
        ConnType::Unknown
    };
    (kind, Some(path.rtt().as_millis() as u64))
}

impl Session {
    pub async fn start(_relay: Option<RelayOpts>) -> Result<Arc<Session>> {
        todo!()
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    pub async fn open_room(&self, _name: &str, _card: Card) -> Result<String> {
        todo!()
    }

    pub async fn invite(&self, _room: &str) -> Result<String> {
        todo!()
    }

    pub async fn join(self: &Arc<Self>, _link: &str, _card: Card) -> Result<JoinState> {
        todo!()
    }

    pub async fn approve(&self, _peer: &str, _remember: bool) -> Result<()> {
        todo!()
    }

    pub async fn reject(&self, _peer: &str) -> Result<()> {
        todo!()
    }

    pub async fn kick(&self, _peer: &str) -> Result<()> {
        todo!()
    }

    pub async fn close(&self, _room: &str) -> Result<()> {
        todo!()
    }

    pub async fn leave(&self, _room: &str) -> Result<()> {
        todo!()
    }

    pub async fn send(
        &self,
        _to: &str,
        _kind: MsgKind,
        _body: String,
        _links: Vec<Link>,
        _reply_to: Option<String>,
    ) -> Result<Vec<String>> {
        todo!()
    }

    pub fn inbox(&self) -> Vec<Msg> {
        todo!()
    }

    pub fn peek_unread(&self) -> Vec<Msg> {
        todo!()
    }

    pub fn peers(&self) -> Overview {
        todo!()
    }

    pub async fn update_card(&self, _card: Card) -> Result<()> {
        todo!()
    }

    pub async fn stop(&self) {
        todo!()
    }

    pub fn log(&self, _since: Option<u64>) -> Vec<LogEntry> {
        todo!()
    }
}
