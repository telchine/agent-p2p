use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::endpoint::{Connection, Incoming, RecvStream, SendStream, presets};
use iroh::{
    Endpoint, PublicKey, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::time::timeout;

use crate::identity;
use crate::proto::{
    ALPN, Card, Frame, Link, Msg, MsgKind, Peer, Ticket, now_secs, random_token, read_frame,
    validate_msg, write_frame,
};

pub const INVITE_TTL: Duration = Duration::from_secs(30 * 60);
pub const RATE_LIMIT: usize = 10;
pub const RATE_WINDOW: Duration = Duration::from_secs(10 * 60);
const LOG_KEEP: usize = 1000;
const UNREAD_KEEP: usize = 1000;
pub const INBOUND_LIMIT: usize = 100;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_HANDSHAKES: usize = 32;
const LINK_QUEUE: usize = 256;
const ERROR_LOG_EVERY: Duration = Duration::from_secs(60);
const CLOSE_GRACE: Duration = Duration::from_secs(3);
const ONLINE_WAIT: Duration = Duration::from_secs(10);
pub const KEPT_WARN: usize = 3;
pub const KEEP_IDLE: Duration = Duration::from_secs(3 * 24 * 60 * 60);
const SAVED_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MAX_SAVED: usize = 10;
pub const KEEPER_ID: &str = "keeper";
pub const NO_DIRECT_PATH: &str = "Could not reach the host directly. Without a relay, both machines must be on the same network (or a VPN like Tailscale). Ask the host to open the room with a relay.";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Relay {
    #[default]
    None,
    N0,
    Custom(RelayUrl),
}

impl FromStr for Relay {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "none" => Ok(Relay::None),
            "n0" => Ok(Relay::N0),
            url => url
                .parse()
                .map(Relay::Custom)
                .map_err(|e| anyhow!("{e}; use n0 or a relay URL like https://relay.example.com")),
        }
    }
}

impl std::fmt::Display for Relay {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Relay::None => f.write_str("none"),
            Relay::N0 => f.write_str("n0"),
            Relay::Custom(url) => write!(f, "{url}"),
        }
    }
}

pub fn relay_mode(relay: &Relay, token: Option<&str>) -> Result<RelayMode> {
    Ok(match (relay, token) {
        (Relay::Custom(url), token) => {
            let mut config = RelayConfig::from(url.clone());
            if let Some(token) = token {
                config = config.with_auth_token(token);
            }
            RelayMode::Custom(config.into())
        }
        (_, Some(_)) => bail!("--relay-token needs --relay <url>"),
        (Relay::None, None) => RelayMode::Custom(RelayMap::empty()),
        (Relay::N0, None) => RelayMode::Default,
    })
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

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Host => "host",
            Role::Member => "member",
        }
    }
}

impl PeerStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PeerStatus::Pending => "pending",
            PeerStatus::Active => "active",
        }
    }
}

impl ConnType {
    pub fn as_str(self) -> &'static str {
        match self {
            ConnType::Direct => "direct",
            ConnType::Relay => "relay",
            ConnType::Unknown => "-",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Overview {
    pub session: String,
    pub pid: u32,
    pub identity: String,
    pub transport: String,
    pub rooms: Vec<RoomView>,
    pub unread: usize,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cwd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomView {
    pub id: String,
    pub name: String,
    pub role: Role,
    pub joined: bool,
    #[serde(default)]
    pub kept: bool,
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

pub struct Session {
    id: String,
    socket: PathBuf,
    home: PathBuf,
    identity: SecretKey,
    endpoint: Endpoint,
    relay: Relay,
    relay_token: Option<String>,
    keeper: bool,
    stopped: AtomicBool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    rooms: HashMap<String, Room>,
    unread: VecDeque<Msg>,
    log: VecDeque<LogEntry>,
    next_seq: u64,
    sent: HashMap<String, VecDeque<Instant>>,
    last_incoming_error: Option<Instant>,
    received: u64,
    notified: u64,
    arrivals: Option<mpsc::UnboundedSender<(u64, Instant)>>,
}

struct Room {
    id: String,
    name: String,
    role: Role,
    card: Card,
    joined: bool,
    invites: Vec<Invite>,
    members: HashMap<String, Member>,
    uplink: Option<PeerLink>,
    relay: Option<RelayUrl>,
    flood_logged: bool,
    passes: HashMap<String, String>,
    ticket: Option<Ticket>,
    idle_since: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedRoom {
    pub name: String,
    pub ticket: Ticket,
    pub saved: u64,
}

fn saved_path(home: &Path) -> PathBuf {
    home.join("rooms.json")
}

pub fn load_saved(home: &Path) -> Vec<SavedRoom> {
    let Ok(bytes) = std::fs::read(saved_path(home)) else {
        return vec![];
    };
    let mut rooms: Vec<SavedRoom> = serde_json::from_slice(&bytes).unwrap_or_default();
    let now = now_secs();
    rooms.retain(|r| now.saturating_sub(r.saved) < SAVED_TTL.as_secs());
    rooms
}

// ponytail: read-modify-write without a lock, two sessions saving at the same instant can drop one entry
fn edit_saved(home: &Path, edit: impl FnOnce(&mut Vec<SavedRoom>)) -> Result<()> {
    let mut rooms = load_saved(home);
    edit(&mut rooms);
    rooms.sort_by_key(|r| std::cmp::Reverse(r.saved));
    rooms.truncate(MAX_SAVED);
    identity::write_private(&saved_path(home), &serde_json::to_vec(&rooms)?)
}

struct Invite {
    secret: String,
    expires: u64,
}

struct Member {
    peer: Peer,
    status: PeerStatus,
    link: Option<PeerLink>,
}

#[derive(Clone)]
struct PeerLink {
    conn: Connection,
    tx: mpsc::Sender<Frame>,
}

impl PeerLink {
    fn same(&self, other: &PeerLink) -> bool {
        self.tx.same_channel(&other.tx)
    }

    fn send(&self, frame: Frame) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(frame) {
            self.conn.close(2u32.into(), b"too slow");
        }
    }
}

fn spawn_link(conn: Connection, mut send: SendStream) -> PeerLink {
    let (tx, mut rx) = mpsc::channel::<Frame>(LINK_QUEUE);
    let closer = conn.clone();
    tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            let last = matches!(frame, Frame::Rejected { .. } | Frame::Kicked | Frame::Bye);
            if write_frame(&mut send, &frame).await.is_err() || last {
                break;
            }
        }
        let _ = send.finish();
        let _ = timeout(CLOSE_GRACE, closer.closed()).await;
        closer.close(0u32.into(), b"bye");
    });
    PeerLink { conn, tx }
}

pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

pub fn short(id: &str) -> &str {
    id.get(..16).unwrap_or(id)
}

pub fn label(peer: &Peer) -> String {
    let name: String = clean(&peer.card.name).chars().take(64).collect();
    let name = if name.is_empty() {
        "anonymous"
    } else {
        name.as_str()
    };
    let key = if peer.identity.is_empty() {
        &peer.transport
    } else {
        &peer.identity
    };
    format!("{name} ({})", short(key))
}

pub fn matches(peer: &Peer, query: &str) -> bool {
    !query.is_empty()
        && (peer.card.name == query
            || peer.identity == query
            || label(peer) == query
            || peer.transport.starts_with(query))
}

fn broadcast(room: &Room, frame: &Frame, except: Option<&str>) {
    for m in room.members.values() {
        if m.status != PeerStatus::Active || Some(m.peer.transport.as_str()) == except {
            continue;
        }
        if let Some(link) = &m.link {
            link.send(frame.clone());
        }
    }
}

fn capped(mut peer: Peer) -> Peer {
    peer.card = peer.card.capped();
    peer
}

fn apply_welcome(room: &mut Room, name: &str, members: &[Peer]) {
    room.name = clean(name);
    room.joined = true;
    room.members = members
        .iter()
        .map(|p| {
            (
                p.transport.clone(),
                Member {
                    peer: capped(p.clone()),
                    status: PeerStatus::Active,
                    link: None,
                },
            )
        })
        .collect();
}

fn rate_error(who: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "rate limit reached: at most {RATE_LIMIT} messages per {} minutes to {who}. Wait before sending more, or ask your human.",
        RATE_WINDOW.as_secs() / 60
    )
}

impl State {
    fn log(&mut self, room: Option<&str>, text: String, msg: Option<Msg>) {
        self.next_seq += 1;
        self.log.push_back(LogEntry {
            seq: self.next_seq,
            at: now_secs(),
            room: room.map(str::to_string),
            text,
            msg,
        });
        if self.log.len() > LOG_KEEP {
            self.log.pop_front();
        }
    }

    fn deliver(&mut self, msg: Msg) {
        let room = msg.room.clone();
        self.log(
            Some(&room),
            format!("{} -> you: {}", msg.from, msg.kind.as_str()),
            Some(msg.clone()),
        );
        self.unread.push_back(msg);
        if self.unread.len() > UNREAD_KEEP {
            self.unread.pop_front();
        }
        self.received += 1;
        if let Some(tx) = &self.arrivals {
            let _ = tx.send((self.received, Instant::now()));
        }
    }

    fn overdue(&mut self, seq: u64) -> Option<String> {
        let oldest = self.received + 1 - self.unread.len() as u64;
        if seq < oldest || seq <= self.notified {
            return None;
        }
        let first = oldest.max(self.notified + 1);
        let batch = self.received - first + 1;
        let msg = self.unread.get((first - oldest) as usize)?;
        self.notified = self.received;
        let more = match batch {
            1 => String::new(),
            n => format!(" and {} more", n - 1),
        };
        Some(format!(
            "{} from {}{more}",
            msg.kind.as_str(),
            clean(&msg.from)
        ))
    }

    fn rate_ok(&mut self, key: &str, limit: usize) -> bool {
        let now = Instant::now();
        let stamps = self.sent.entry(key.to_string()).or_default();
        while stamps
            .front()
            .is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW)
        {
            stamps.pop_front();
        }
        stamps.len() < limit
    }

    fn forget_rates(&mut self, id: &str) {
        self.sent.retain(|key, _| !key.contains(id));
    }

    fn record_sent(&mut self, key: &str) {
        self.sent
            .entry(key.to_string())
            .or_default()
            .push_back(Instant::now());
    }

    fn find_room(&self, query: &str) -> Result<String> {
        if self.rooms.contains_key(query) {
            return Ok(query.to_string());
        }
        let hits: Vec<&Room> = self
            .rooms
            .values()
            .filter(|r| r.name == query || (!query.is_empty() && r.id.starts_with(query)))
            .collect();
        match hits.as_slice() {
            [one] => Ok(one.id.clone()),
            [] => bail!("no room matches {query}"),
            _ => bail!("{query} matches several rooms; use the room id"),
        }
    }

    fn resolve(
        &self,
        query: &str,
        room: Option<&str>,
        want: impl Fn(&Room, &Member) -> bool,
    ) -> Result<(String, String)> {
        ensure!(!query.is_empty(), "name a peer");
        let room = room.map(|r| self.find_room(r)).transpose()?;
        let candidates: Vec<(&Room, &Member)> = self
            .rooms
            .values()
            .filter(|r| room.as_ref().is_none_or(|id| *id == r.id))
            .flat_map(|r| r.members.values().map(move |m| (r, m)))
            .filter(|(r, m)| want(r, m))
            .collect();
        let exact: Vec<_> = candidates
            .iter()
            .filter(|(_, m)| m.peer.transport == query)
            .copied()
            .collect();
        let hits: Vec<_> = if exact.is_empty() {
            candidates
                .into_iter()
                .filter(|(_, m)| matches(&m.peer, query))
                .collect()
        } else {
            exact
        };
        match hits.as_slice() {
            [(r, m)] => Ok((r.id.clone(), m.peer.transport.clone())),
            [] => bail!("no peer matches {query}"),
            _ => {
                let list: Vec<String> = hits
                    .iter()
                    .map(|(r, m)| {
                        format!(
                            "{} transport {} in room {}",
                            label(&m.peer),
                            m.peer.transport,
                            r.name
                        )
                    })
                    .collect();
                bail!(
                    "{query} matches several peers: {}. Use the full transport id, and the room if the peer is in several",
                    list.join("; ")
                )
            }
        }
    }

    fn take_invite(&mut self, secret: &str) -> Option<(String, u64)> {
        let mut found = None;
        for room in self.rooms.values_mut().filter(|r| r.role == Role::Host) {
            if let Some(i) = room
                .invites
                .iter()
                .position(|inv| identity::ct_eq(inv.secret.as_bytes(), secret.as_bytes()))
            {
                let invite = room.invites.swap_remove(i);
                found = Some((room.id.clone(), invite.expires));
            }
        }
        found
    }

    fn take_pass(&mut self, identity: &str, secret: &str) -> Option<String> {
        let room = self.rooms.values_mut().find(|r| {
            r.role == Role::Host
                && r.passes
                    .get(identity)
                    .is_some_and(|p| identity::ct_eq(p.as_bytes(), secret.as_bytes()))
        })?;
        room.passes.remove(identity);
        Some(room.id.clone())
    }

    fn remove_member(&mut self, room_id: &str, transport: &str, frame: Frame, verb: &str) {
        let Some(room) = self.rooms.get_mut(room_id) else {
            return;
        };
        let Some(m) = room.members.remove(transport) else {
            return;
        };
        if let Some(link) = &m.link {
            link.send(frame);
        }
        if m.status == PeerStatus::Active {
            broadcast(
                room,
                &Frame::Left {
                    peer: transport.to_string(),
                },
                None,
            );
        }
        let name = room.name.clone();
        self.forget_rates(transport);
        self.log(Some(&name), format!("{verb} {}", label(&m.peer)), None);
    }

    fn end_room(&mut self, id: &str) -> Vec<Connection> {
        let Some(room) = self.rooms.remove(id) else {
            return vec![];
        };
        let mut conns = vec![];
        let links = room
            .uplink
            .iter()
            .chain(room.members.values().filter_map(|m| m.link.as_ref()));
        for link in links {
            link.send(Frame::Bye);
            conns.push(link.conn.clone());
        }
        self.forget_rates(id);
        for t in room.members.keys() {
            self.forget_rates(t);
        }
        let text = match room.role {
            Role::Host => format!("closed room {}", room.name),
            Role::Member => format!("left room {}", room.name),
        };
        self.log(Some(&room.name), text, None);
        conns
    }
}

pub async fn bind_endpoint(mode: RelayMode) -> Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(mode)
        .bind()
        .await?)
}

fn loopback(addr: SocketAddr) -> SocketAddr {
    let ip = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    SocketAddr::new(ip, addr.port())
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

async fn accept_loop(session: Weak<Session>, endpoint: Endpoint) {
    let handshakes = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    while let Some(incoming) = endpoint.accept().await {
        let Some(session) = session.upgrade() else {
            break;
        };
        let Ok(permit) = handshakes.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        tokio::spawn(async move {
            if let Err(e) = session.clone().host_conn(incoming, permit).await {
                let mut st = session.state();
                if st
                    .last_incoming_error
                    .is_none_or(|t| t.elapsed() >= ERROR_LOG_EVERY)
                {
                    st.last_incoming_error = Some(Instant::now());
                    st.log(
                        None,
                        clean(&format!("incoming connection failed: {e:#}")),
                        None,
                    );
                }
            }
        });
    }
}

impl Session {
    pub async fn start(relay: Relay, relay_token: Option<String>) -> Result<Arc<Session>> {
        let home = identity::home()?;
        let endpoint = bind_endpoint(relay_mode(&relay, relay_token.as_deref())?).await?;
        Self::build(home, endpoint, relay, relay_token, false)
    }

    pub async fn start_keeper(relay: Relay, relay_token: Option<String>) -> Result<Arc<Session>> {
        let home = identity::home()?;
        let endpoint = bind_endpoint(relay_mode(&relay, relay_token.as_deref())?).await?;
        Self::build(home, endpoint, relay, relay_token, true)
    }

    pub fn start_with(home: PathBuf, endpoint: Endpoint) -> Result<Arc<Session>> {
        identity::private_dir(&home)?;
        Self::build(home, endpoint, Relay::None, None, false)
    }

    pub fn keeper_with(home: PathBuf, endpoint: Endpoint) -> Result<Arc<Session>> {
        identity::private_dir(&home)?;
        Self::build(home, endpoint, Relay::None, None, true)
    }

    fn build(
        home: PathBuf,
        endpoint: Endpoint,
        relay: Relay,
        relay_token: Option<String>,
        keeper: bool,
    ) -> Result<Arc<Session>> {
        let identity = identity::load_or_create(&home)?;
        let mut id = random_token();
        id.truncate(12);
        if keeper {
            id = KEEPER_ID.to_string();
        }
        let session = Arc::new(Session {
            socket: crate::ctl::socket_path(&home, &id),
            id,
            home,
            identity,
            endpoint: endpoint.clone(),
            relay,
            relay_token,
            keeper,
            stopped: AtomicBool::new(false),
            state: Mutex::new(State::default()),
        });
        tokio::spawn(accept_loop(Arc::downgrade(&session), endpoint));
        Ok(session)
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn transport(&self) -> String {
        self.endpoint.id().to_string()
    }

    fn self_peer(&self, card: &Card) -> Peer {
        Peer {
            identity: self.identity.public().to_string(),
            transport: self.transport(),
            card: card.clone(),
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    pub async fn open_room(&self, name: &str, card: Card) -> Result<String> {
        self.open_room_past(name, card, false).await
    }

    pub async fn open_room_past(
        &self,
        name: &str,
        card: Card,
        past_warning: bool,
    ) -> Result<String> {
        let name: String = clean(name.trim()).chars().take(64).collect();
        ensure!(!name.is_empty(), "a room needs a name");
        card.validate()?;
        let existing = {
            let st = self.state();
            let hosted: Vec<&Room> = st.rooms.values().filter(|r| r.role == Role::Host).collect();
            let same = hosted.iter().find(|r| r.name == name).map(|r| r.id.clone());
            if same.is_none() && self.keeper && hosted.len() >= KEPT_WARN && !past_warning {
                let names: Vec<&str> = hosted.iter().map(|r| r.name.as_str()).collect();
                bail!(
                    "you already keep {} rooms in the background ({}). Each stays open until it is closed or nobody is connected for 3 days. Ask your human whether to use or close one of these, or to open another anyway (past_warning=true)",
                    hosted.len(),
                    names.join(", ")
                );
            }
            same
        };
        if let Some(id) = existing {
            return self.invite(&id).await;
        }
        let id = random_token();
        {
            let mut st = self.state();
            st.rooms.insert(
                id.clone(),
                Room {
                    id: id.clone(),
                    name: name.clone(),
                    role: Role::Host,
                    card,
                    joined: true,
                    invites: vec![],
                    members: HashMap::new(),
                    uplink: None,
                    relay: None,
                    flood_logged: false,
                    passes: HashMap::new(),
                    ticket: None,
                    idle_since: None,
                },
            );
            st.log(Some(&name), format!("opened room {name}"), None);
        }
        self.invite(&id).await
    }

    pub async fn invite(&self, room: &str) -> Result<String> {
        let (room_id, name, secret, expires) = {
            let mut st = self.state();
            let id = st.find_room(room)?;
            let room = st.rooms.get_mut(&id).context("the room is gone")?;
            ensure!(
                room.role == Role::Host,
                "only the host of {} can invite",
                room.name
            );
            let now = now_secs();
            room.invites.retain(|i| i.expires > now);
            let secret = random_token();
            let expires = now + INVITE_TTL.as_secs();
            room.invites.push(Invite {
                secret: secret.clone(),
                expires,
            });
            let name = room.name.clone();
            st.log(Some(&name), format!("new invite for {name}"), None);
            (id, name, secret, expires)
        };
        if self.relay != Relay::None {
            let _ = timeout(ONLINE_WAIT, self.endpoint.online()).await;
        }
        let mut host = self.endpoint.addr();
        if let Some(warning) = self.relay_warning() {
            self.state().log(Some(&name), warning, None);
        }
        let local = self.endpoint.bound_sockets().into_iter().map(loopback);
        host.addrs.extend(local.map(TransportAddr::Ip));
        let relay = self.own_relay().cloned();
        Ticket {
            host,
            room: room_id,
            secret,
            expires,
            relay_token: relay.as_ref().and(self.relay_token.clone()),
            relay,
        }
        .to_link()
    }

    async fn host_conn(
        self: Arc<Self>,
        incoming: Incoming,
        permit: OwnedSemaphorePermit,
    ) -> Result<()> {
        let (conn, send, recv, hello) = timeout(HANDSHAKE_TIMEOUT, async {
            let conn = incoming.await?;
            let (send, mut recv) = conn.accept_bi().await?;
            let hello = read_frame(&mut recv).await?;
            anyhow::Ok((conn, send, recv, hello))
        })
        .await
        .context("handshake timed out")??;
        drop(permit);
        let transport = conn.remote_id().to_string();
        let Some(Frame::Hello {
            invite_secret,
            card,
            identity: claimed,
            signature,
        }) = hello
        else {
            conn.close(1u32.into(), b"expected hello");
            bail!("peer did not say hello");
        };
        let link = spawn_link(conn.clone(), send);
        let reject = |reason: &str| {
            link.send(Frame::Rejected {
                reason: reason.to_string(),
            });
        };
        if let Err(e) = identity::verify_binding(&claimed, &card, &transport, &signature) {
            reject("the card signature does not match");
            return Err(e);
        }
        let claimed = claimed.parse::<PublicKey>()?.to_string();
        let known = (self.keeper && claimed == self.identity.public().to_string())
            || identity::is_known(&self.home, &claimed).unwrap_or(false);
        let peer = Peer {
            identity: claimed,
            transport: transport.clone(),
            card: card.capped(),
        };
        let (room_id, expires, known) = {
            let mut st = self.state();
            let (room_id, expires, known) = match st.take_invite(&invite_secret) {
                Some((room_id, expires)) => (room_id, expires, known),
                None => match st.take_pass(&peer.identity, &invite_secret) {
                    Some(room_id) => (room_id, u64::MAX, true),
                    None => {
                        reject("this invite is not valid or was already used");
                        return Ok(());
                    }
                },
            };
            if expires <= now_secs() {
                reject("this invite has expired");
                return Ok(());
            }
            let Some(room) = st.rooms.get_mut(&room_id) else {
                reject("the room is closed");
                return Ok(());
            };
            if room.members.contains_key(&transport) {
                reject("you are already in this room");
                return Ok(());
            }
            room.members.insert(
                transport.clone(),
                Member {
                    peer: peer.clone(),
                    status: PeerStatus::Pending,
                    link: Some(link.clone()),
                },
            );
            let name = room.name.clone();
            if known {
                self.admit(&mut st, &room_id, &transport);
                st.log(
                    Some(&name),
                    format!("{} joined (remembered)", label(&peer)),
                    None,
                );
            } else {
                link.send(Frame::Pending);
                st.log(
                    Some(&name),
                    format!(
                        "{} wants to join {name}. Approve with: agent-p2p approve {transport}",
                        label(&peer)
                    ),
                    None,
                );
            }
            (room_id, expires, known)
        };
        if !known {
            self.expire_pending(&room_id, &transport, expires);
        }
        self.host_read(&room_id, &transport, &link, recv).await;
        Ok(())
    }

    fn expire_pending(self: &Arc<Self>, room_id: &str, transport: &str, expires: u64) {
        let session = Arc::downgrade(self);
        let wait = Duration::from_secs(expires.saturating_sub(now_secs()));
        let (room_id, transport) = (room_id.to_string(), transport.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(session) = session.upgrade() else {
                return;
            };
            let mut st = session.state();
            let pending = st
                .rooms
                .get(&room_id)
                .and_then(|r| r.members.get(&transport))
                .is_some_and(|m| m.status == PeerStatus::Pending);
            if pending {
                st.remove_member(
                    &room_id,
                    &transport,
                    Frame::Rejected {
                        reason: "approval timed out".into(),
                    },
                    "approval timed out for",
                );
            }
        });
    }

    fn admit(&self, st: &mut State, room_id: &str, transport: &str) -> Option<Peer> {
        let room = st.rooms.get_mut(room_id)?;
        let host = self.self_peer(&room.card);
        let member = room.members.get_mut(transport)?;
        member.status = PeerStatus::Active;
        let joiner = member.peer.clone();
        let link = member.link.clone();
        let pass = self.keeper.then(random_token);
        if let Some(pass) = &pass {
            room.passes.insert(joiner.identity.clone(), pass.clone());
        }
        let mut members = vec![host];
        members.extend(
            room.members
                .values()
                .filter(|m| m.status == PeerStatus::Active && m.peer.transport != transport)
                .map(|m| m.peer.clone()),
        );
        if let Some(link) = link {
            link.send(Frame::Welcome {
                room_name: room.name.clone(),
                members,
                pass,
            });
        }
        broadcast(
            room,
            &Frame::Joined {
                peer: joiner.clone(),
            },
            Some(transport),
        );
        Some(joiner)
    }

    async fn host_read(
        &self,
        room_id: &str,
        transport: &str,
        link: &PeerLink,
        mut recv: RecvStream,
    ) {
        while let Ok(Some(frame)) = read_frame(&mut recv).await {
            match frame {
                Frame::Msg(msg) => self.host_forward(room_id, transport, msg),
                Frame::CardUpdate { peer } => self.host_card_update(room_id, transport, peer.card),
                Frame::Bye => break,
                _ => {}
            }
        }
        link.conn.close(0u32.into(), b"bye");
        let mut st = self.state();
        let current = st
            .rooms
            .get(room_id)
            .and_then(|r| r.members.get(transport))
            .and_then(|m| m.link.as_ref())
            .is_some_and(|l| l.same(link));
        if current {
            st.remove_member(room_id, transport, Frame::Bye, "disconnected:");
        }
    }

    fn host_forward(&self, room_id: &str, sender: &str, mut msg: Msg) {
        enum Dest {
            All,
            Me,
            Peer(String, Option<PeerLink>),
        }
        let me = self.transport();
        let mut st = self.state();
        let Some(room) = st.rooms.get(room_id) else {
            return;
        };
        let Some(from) = room
            .members
            .get(sender)
            .filter(|m| m.status == PeerStatus::Active)
        else {
            return;
        };
        let from = label(&from.peer);
        let room_name = room.name.clone();
        if let Err(e) = validate_msg(&msg) {
            let text = clean(&format!("dropped a message from {from}: {e}"));
            st.log(Some(&room_name), text, None);
            return;
        }
        let dest = match msg.to.as_deref() {
            None => Dest::All,
            Some(to) if to == me => Dest::Me,
            Some(to) => match room
                .members
                .get(to)
                .filter(|m| m.status == PeerStatus::Active && to != sender)
            {
                Some(m) => Dest::Peer(label(&m.peer), m.link.clone()),
                None => {
                    let text = format!("dropped a message from {from} to an unknown peer");
                    st.log(Some(&room_name), text, None);
                    return;
                }
            },
        };
        let key = format!("{sender}>{}", msg.to.as_deref().unwrap_or("all"));
        if !st.rate_ok(&key, RATE_LIMIT) {
            st.log(
                Some(&room_name),
                format!("dropped a message from {from}: rate limit"),
                None,
            );
            return;
        }
        st.record_sent(&key);
        msg.from = from;
        msg.room = room_name.clone();
        match dest {
            Dest::All => {
                if let Some(room) = st.rooms.get(room_id) {
                    broadcast(room, &Frame::Msg(msg.clone()), Some(sender));
                }
                st.deliver(msg);
            }
            Dest::Me => st.deliver(msg),
            Dest::Peer(to_label, link) => {
                if let Some(link) = link {
                    link.send(Frame::Msg(msg.clone()));
                }
                let text = format!("{} -> {to_label}: {}", msg.from, msg.kind.as_str());
                st.log(Some(&room_name), text, Some(msg));
            }
        }
    }

    fn host_card_update(&self, room_id: &str, transport: &str, card: Card) {
        let mut st = self.state();
        let active = st
            .rooms
            .get(room_id)
            .and_then(|r| r.members.get(transport))
            .is_some_and(|m| m.status == PeerStatus::Active);
        let key = format!("card@{transport}");
        if !active || !st.rate_ok(&key, RATE_LIMIT) {
            return;
        }
        st.record_sent(&key);
        let Some(room) = st.rooms.get_mut(room_id) else {
            return;
        };
        let Some(member) = room.members.get_mut(transport) else {
            return;
        };
        member.peer.card = card.capped();
        let peer = member.peer.clone();
        broadcast(
            room,
            &Frame::CardUpdate { peer: peer.clone() },
            Some(transport),
        );
        let name = room.name.clone();
        st.log(
            Some(&name),
            format!("{} updated their card", label(&peer)),
            None,
        );
    }

    pub fn relay_warning(&self) -> Option<String> {
        if self.relay == Relay::None || self.endpoint.addr().relay_urls().next().is_some() {
            return None;
        }
        Some(format!(
            "relay {} is not reachable, so this invite only works on this network. Check the relay is up (GET /ping answers 200) and that no firewall blocks it.",
            self.relay
        ))
    }

    fn own_relay(&self) -> Option<&RelayUrl> {
        match &self.relay {
            Relay::Custom(url) => Some(url),
            _ => None,
        }
    }

    async fn use_ticket_relay(&self, ticket: &Ticket) {
        let Some(url) = ticket.relay.as_ref() else {
            return;
        };
        if self.own_relay() == Some(url) {
            return;
        }
        let mut config = RelayConfig::from(url.clone());
        if let Some(token) = &ticket.relay_token {
            config = config.with_auth_token(token.clone());
        }
        self.endpoint
            .insert_relay(url.clone(), Arc::new(config))
            .await;
    }

    async fn release_relay(&self, url: Option<RelayUrl>) {
        let Some(url) = url else {
            return;
        };
        let own = self.own_relay() == Some(&url);
        let used = self
            .state()
            .rooms
            .values()
            .any(|r| r.relay.as_ref() == Some(&url));
        if !own && !used {
            self.endpoint.remove_relay(&url).await;
        }
    }

    pub async fn join(self: &Arc<Self>, link: &str, card: Card) -> Result<JoinState> {
        let ticket = Ticket::from_link(link)?;
        ensure!(
            !ticket.is_expired(),
            "this invite has expired; ask the host for a new one"
        );
        card.validate()?;
        let already = self.state().rooms.contains_key(&ticket.room);
        ensure!(!already, "you are already in this room");
        self.use_ticket_relay(&ticket).await;
        let result = self.connect_join(&ticket, card).await;
        if !matches!(result, Ok(JoinState::Pending | JoinState::Joined { .. })) {
            self.release_relay(ticket.relay.clone()).await;
        }
        result
    }

    async fn connect_join(self: &Arc<Self>, ticket: &Ticket, card: Card) -> Result<JoinState> {
        let mut host = ticket.host.clone();
        if let Some(url) = &ticket.relay
            && host.relay_urls().next().is_none()
        {
            host.addrs.insert(TransportAddr::Relay(url.clone()));
        }
        let relayed = host.relay_urls().next().is_some();
        let conn = match self.endpoint.connect(host, ALPN).await {
            Ok(conn) => conn,
            Err(_) if !relayed => bail!(NO_DIRECT_PATH),
            Err(e) => return Err(anyhow!(e).context("could not reach the host")),
        };
        let (send, mut recv) = conn.open_bi().await?;
        let link = spawn_link(conn.clone(), send);
        let signature = identity::sign_binding(&self.identity, &card, &self.transport())?;
        link.send(Frame::Hello {
            invite_secret: ticket.secret.clone(),
            card: card.clone(),
            identity: self.identity.public().to_string(),
            signature,
        });
        let first = timeout(HANDSHAKE_TIMEOUT, read_frame(&mut recv))
            .await
            .context("the host did not answer")??;
        let mut pass = None;
        let state = match first {
            Some(Frame::Pending) => JoinState::Pending,
            Some(Frame::Welcome {
                room_name,
                members,
                pass: p,
            }) => {
                pass = p;
                JoinState::Joined {
                    room_name,
                    members: members.into_iter().map(capped).collect(),
                }
            }
            Some(Frame::Rejected { reason }) => {
                conn.close(0u32.into(), b"rejected");
                return Ok(JoinState::Rejected {
                    reason: clean(&reason),
                });
            }
            _ => {
                conn.close(1u32.into(), b"protocol");
                bail!("the host sent an unexpected reply");
            }
        };
        {
            let mut room = Room {
                id: ticket.room.clone(),
                name: short(&ticket.room).to_string(),
                role: Role::Member,
                card,
                joined: false,
                invites: vec![],
                members: HashMap::new(),
                uplink: Some(link.clone()),
                relay: ticket.relay.clone(),
                flood_logged: false,
                passes: HashMap::new(),
                ticket: Some(ticket.clone()),
                idle_since: None,
            };
            match &state {
                JoinState::Joined { room_name, members } => {
                    apply_welcome(&mut room, room_name, members)
                }
                _ => {
                    let host = conn.remote_id().to_string();
                    room.members.insert(
                        host.clone(),
                        Member {
                            peer: Peer {
                                identity: String::new(),
                                transport: host,
                                card: Card {
                                    name: "host".into(),
                                    ..Card::default()
                                },
                            },
                            status: PeerStatus::Pending,
                            link: None,
                        },
                    );
                }
            }
            let text = if room.joined {
                format!("joined room {}", room.name)
            } else {
                "waiting for the host to approve".to_string()
            };
            self.save_pass(&room, pass);
            let name = room.name.clone();
            let mut st = self.state();
            st.rooms.insert(ticket.room.clone(), room);
            st.log(Some(&name), text, None);
        }
        tokio::spawn(self.clone().member_read(ticket.room.clone(), link, recv));
        Ok(state)
    }

    async fn member_read(self: Arc<Self>, room_id: String, link: PeerLink, mut recv: RecvStream) {
        let mut ended = false;
        let reason = loop {
            let frame = match read_frame(&mut recv).await {
                Ok(Some(frame)) => frame,
                Ok(None) => break "the host closed the connection".to_string(),
                Err(e) => break clean(&format!("connection to the host lost: {e}")),
            };
            let mut st = self.state();
            let Some(room) = st
                .rooms
                .get_mut(&room_id)
                .filter(|r| r.uplink.as_ref().is_some_and(|l| l.same(&link)))
            else {
                link.conn.close(0u32.into(), b"bye");
                return;
            };
            let name = room.name.clone();
            let joined = room.joined;
            match frame {
                Frame::Welcome {
                    room_name,
                    members,
                    pass,
                } => {
                    apply_welcome(room, &room_name, &members);
                    self.save_pass(room, pass);
                    let name = room.name.clone();
                    st.log(Some(&name), format!("joined room {name}"), None);
                }
                Frame::Joined { peer } => {
                    let peer = capped(peer);
                    let text = format!("{} joined", label(&peer));
                    room.members.insert(
                        peer.transport.clone(),
                        Member {
                            peer,
                            status: PeerStatus::Active,
                            link: None,
                        },
                    );
                    st.log(Some(&name), text, None);
                }
                Frame::Left { peer } => {
                    if let Some(m) = room.members.remove(&peer) {
                        st.forget_rates(&peer);
                        st.log(Some(&name), format!("{} left", label(&m.peer)), None);
                    }
                }
                Frame::CardUpdate { peer } => {
                    if let Some(m) = room.members.get_mut(&peer.transport) {
                        m.peer.card = peer.card.capped();
                        let text = format!("{} updated their card", label(&m.peer));
                        st.log(Some(&name), text, None);
                    }
                }
                Frame::Msg(mut msg) => {
                    if !joined || validate_msg(&msg).is_err() {
                        continue;
                    }
                    let key = format!("in@{room_id}");
                    if st.rate_ok(&key, INBOUND_LIMIT) {
                        st.record_sent(&key);
                        if let Some(room) = st.rooms.get_mut(&room_id) {
                            room.flood_logged = false;
                        }
                        msg.room = name;
                        st.deliver(msg);
                    } else if let Some(room) = st.rooms.get_mut(&room_id)
                        && !room.flood_logged
                    {
                        room.flood_logged = true;
                        let text = "too many messages from this room; dropping some".to_string();
                        st.log(Some(&name), text, None);
                    }
                }
                Frame::Rejected { reason } => {
                    ended = true;
                    break format!("the host declined: {}", clean(&reason));
                }
                Frame::Kicked => {
                    ended = true;
                    break "you were removed by the host".to_string();
                }
                Frame::Bye => {
                    ended = true;
                    break "the host closed the room".to_string();
                }
                _ => {}
            }
        };
        link.conn.close(0u32.into(), b"bye");
        let relay = {
            let mut st = self.state();
            let current = st
                .rooms
                .get(&room_id)
                .and_then(|r| r.uplink.as_ref())
                .is_some_and(|l| l.same(&link));
            if !current {
                return;
            }
            let Some(room) = st.rooms.remove(&room_id) else {
                return;
            };
            st.forget_rates(&room_id);
            st.log(Some(&room.name), reason, None);
            room.relay
        };
        if ended {
            self.forget_saved(&room_id);
        }
        self.release_relay(relay).await;
    }

    pub async fn approve(&self, peer: &str, remember: bool) -> Result<()> {
        let joiner = {
            let mut st = self.state();
            let (room_id, transport) = st
                .resolve(peer, None, |r, m| {
                    r.role == Role::Host && m.status == PeerStatus::Pending
                })
                .with_context(|| format!("no single waiting peer matches {peer}"))?;
            let joiner = self
                .admit(&mut st, &room_id, &transport)
                .context("that peer is gone")?;
            let name = st.rooms.get(&room_id).map(|r| r.name.clone());
            st.log(
                name.as_deref(),
                format!("approved {}", label(&joiner)),
                None,
            );
            joiner
        };
        if remember {
            identity::add_known(&self.home, &joiner.identity, Some(&joiner.card.name))?;
        }
        Ok(())
    }

    pub async fn reject(&self, peer: &str) -> Result<()> {
        let mut st = self.state();
        let (room_id, transport) = st
            .resolve(peer, None, |r, m| {
                r.role == Role::Host && m.status == PeerStatus::Pending
            })
            .with_context(|| format!("no single waiting peer matches {peer}"))?;
        st.remove_member(
            &room_id,
            &transport,
            Frame::Rejected {
                reason: "the host declined".into(),
            },
            "rejected",
        );
        Ok(())
    }

    pub async fn kick(&self, peer: &str) -> Result<()> {
        let mut st = self.state();
        let (room_id, transport) = st
            .resolve(peer, None, |r, _| r.role == Role::Host)
            .with_context(|| format!("no single peer in a room you host matches {peer}"))?;
        if let Some(room) = st.rooms.get_mut(&room_id)
            && let Some(identity) = room
                .members
                .get(&transport)
                .map(|m| m.peer.identity.clone())
        {
            room.passes.remove(&identity);
        }
        st.remove_member(&room_id, &transport, Frame::Kicked, "removed");
        Ok(())
    }

    pub async fn close(&self, room: &str) -> Result<()> {
        let mut st = self.state();
        let id = st.find_room(room)?;
        let hosted = st.rooms.get(&id).is_some_and(|r| r.role == Role::Host);
        ensure!(hosted, "you do not host {room}; use leave");
        st.end_room(&id);
        Ok(())
    }

    pub async fn leave(&self, room: &str) -> Result<Role> {
        let live = self.state().find_room(room);
        let id = match live {
            Ok(id) => id,
            Err(e) => {
                let saved = self.find_saved(room).map_err(|_| e)?;
                self.forget_saved(&saved.ticket.room);
                return Ok(Role::Member);
            }
        };
        let (role, relay) = {
            let mut st = self.state();
            let room = st.rooms.get(&id).context("the room is gone")?;
            let found = (room.role, room.relay.clone());
            st.end_room(&id);
            found
        };
        if role == Role::Member {
            self.forget_saved(&id);
        }
        self.release_relay(relay).await;
        Ok(role)
    }

    pub async fn rejoin(self: &Arc<Self>, room: &str, card: Card) -> Result<JoinState> {
        let saved = self.find_saved(room)?;
        let state = self.join(&saved.ticket.to_link()?, card).await?;
        if matches!(state, JoinState::Rejected { .. }) {
            self.forget_saved(&saved.ticket.room);
        }
        Ok(state)
    }

    pub fn saved_rooms(&self) -> Vec<SavedRoom> {
        load_saved(&self.home)
    }

    fn find_saved(&self, query: &str) -> Result<SavedRoom> {
        let rooms = self.saved_rooms();
        let hits: Vec<&SavedRoom> = rooms
            .iter()
            .filter(|r| r.name == query || (!query.is_empty() && r.ticket.room.starts_with(query)))
            .collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => bail!("no room you were in before matches {query}"),
            _ => bail!("{query} matches several earlier rooms; use the room id"),
        }
    }

    fn save_pass(&self, room: &Room, pass: Option<String>) {
        let (Some(pass), Some(ticket)) = (pass, &room.ticket) else {
            return;
        };
        let saved = SavedRoom {
            name: room.name.clone(),
            ticket: Ticket {
                secret: pass,
                expires: u64::MAX,
                ..ticket.clone()
            },
            saved: now_secs(),
        };
        let result = edit_saved(&self.home, |rooms| {
            rooms.retain(|r| r.ticket.room != saved.ticket.room);
            rooms.push(saved);
        });
        if let Err(e) = result {
            self.state().log(
                None,
                clean(&format!("could not save the room: {e:#}")),
                None,
            );
        }
    }

    fn forget_saved(&self, room_id: &str) {
        let _ = edit_saved(&self.home, |rooms| {
            rooms.retain(|r| r.ticket.room != room_id)
        });
    }

    pub fn sweep_idle(&self, now: u64) -> bool {
        let mut st = self.state();
        let mut idle = vec![];
        for room in st.rooms.values_mut() {
            if room
                .members
                .values()
                .any(|m| m.status == PeerStatus::Active)
            {
                room.idle_since = None;
                continue;
            }
            let since = *room.idle_since.get_or_insert(now);
            if now.saturating_sub(since) >= KEEP_IDLE.as_secs() {
                idle.push(room.id.clone());
            }
        }
        for id in idle {
            st.end_room(&id);
        }
        st.rooms.is_empty()
    }

    pub async fn send(
        &self,
        to: &str,
        room: Option<&str>,
        kind: MsgKind,
        body: String,
        links: Vec<Link>,
        reply_to: Option<String>,
    ) -> Result<String> {
        let mut st = self.state();
        let (room_id, target) = if to == "all" {
            ensure!(
                kind == MsgKind::HeadsUp,
                "to=\"all\" is only for a heads_up; address one peer"
            );
            let rooms: Vec<String> = match room {
                Some(r) => vec![st.find_room(r)?],
                None => st.rooms.keys().cloned().collect(),
            };
            let rooms: Vec<String> = rooms
                .into_iter()
                .filter(|id| st.rooms.get(id).is_some_and(|r| r.joined))
                .collect();
            match rooms.as_slice() {
                [one] => (one.clone(), None),
                [] => bail!("you are not in any room yet"),
                _ => bail!("you are in several rooms; name the room to send to all"),
            }
        } else {
            let (room, transport) =
                st.resolve(to, room, |r, m| r.joined && m.status == PeerStatus::Active)?;
            (room, Some(transport))
        };
        let key = target.clone().unwrap_or_else(|| format!("all@{room_id}"));
        if !st.rate_ok(&key, RATE_LIMIT) {
            return Err(rate_error(target.as_deref().map(short).unwrap_or("all")));
        }
        let room = st.rooms.get(&room_id).context("the room is gone")?;
        let mut id = random_token();
        id.truncate(12);
        let msg = Msg {
            id: id.clone(),
            room: room.name.clone(),
            from: label(&self.self_peer(&room.card)),
            to: target.clone(),
            kind,
            body,
            links,
            reply_to,
        };
        validate_msg(&msg)?;
        let frame = Frame::Msg(msg.clone());
        match (room.role, &target) {
            (Role::Host, Some(t)) => {
                if let Some(link) = room.members.get(t).and_then(|m| m.link.as_ref()) {
                    link.send(frame);
                }
            }
            (Role::Host, None) => broadcast(room, &frame, None),
            (Role::Member, _) => {
                if let Some(link) = &room.uplink {
                    link.send(frame);
                }
            }
        }
        let to_label = target
            .as_ref()
            .and_then(|t| room.members.get(t))
            .map(|m| label(&m.peer))
            .unwrap_or_else(|| "all".to_string());
        let name = room.name.clone();
        st.record_sent(&key);
        st.log(
            Some(&name),
            format!("you -> {to_label}: {}", kind.as_str()),
            Some(msg),
        );
        Ok(id)
    }

    pub fn inbox(&self, max: usize, max_bytes: usize) -> Vec<Msg> {
        let mut st = self.state();
        let mut bytes = 0;
        let mut take = 0;
        for m in &st.unread {
            bytes += m.body.len()
                + m.links
                    .iter()
                    .map(|l| l.url.len() + l.title.as_ref().map_or(0, String::len))
                    .sum::<usize>();
            if take == max || (take > 0 && bytes > max_bytes) {
                break;
            }
            take += 1;
        }
        st.unread.drain(..take).collect()
    }

    pub fn notify_undelivered(
        self: &Arc<Self>,
        grace: Duration,
        show: impl Fn(&str) + Send + 'static,
    ) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        self.state().arrivals = Some(tx);
        let session = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some((seq, at)) = rx.recv().await {
                tokio::time::sleep_until((at + grace).into()).await;
                let Some(session) = session.upgrade() else {
                    return;
                };
                if let Some(text) = session.state().overdue(seq) {
                    show(&text);
                }
            }
        });
    }

    pub fn peers(&self) -> Overview {
        let st = self.state();
        let mut rooms: Vec<RoomView> = st
            .rooms
            .values()
            .map(|room| {
                let uplink = room.uplink.as_ref();
                let host = uplink.map(|l| l.conn.remote_id().to_string());
                let mut peers: Vec<PeerView> = room
                    .members
                    .values()
                    .map(|m| {
                        let via = m.link.as_ref().or_else(|| {
                            uplink.filter(|_| host.as_deref() == Some(m.peer.transport.as_str()))
                        });
                        let (conn, latency_ms) = via
                            .map(|l| conn_info(&l.conn))
                            .unwrap_or((ConnType::Unknown, None));
                        PeerView {
                            peer: m.peer.clone(),
                            status: m.status,
                            conn,
                            latency_ms,
                        }
                    })
                    .collect();
                peers.sort_by_key(|p| p.peer.card.name.clone());
                RoomView {
                    id: room.id.clone(),
                    name: room.name.clone(),
                    role: room.role,
                    joined: room.joined,
                    kept: self.keeper && room.role == Role::Host,
                    peers,
                }
            })
            .collect();
        rooms.sort_by_key(|r| r.name.clone());
        Overview {
            session: self.id.clone(),
            pid: std::process::id(),
            identity: self.identity.public().to_string(),
            transport: self.transport(),
            rooms,
            unread: st.unread.len(),
            name: st
                .rooms
                .values()
                .map(|room| room.card.name.clone())
                .find(|name| !name.is_empty())
                .unwrap_or_default(),
            cwd: std::env::current_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default(),
        }
    }

    pub async fn update_card(&self, card: Card) -> Result<()> {
        card.validate()?;
        let peer = self.self_peer(&card);
        let mut st = self.state();
        for room in st.rooms.values_mut() {
            room.card = card.clone();
            let frame = Frame::CardUpdate { peer: peer.clone() };
            match room.role {
                Role::Host => broadcast(room, &frame, None),
                Role::Member => {
                    if let Some(link) = &room.uplink {
                        link.send(frame);
                    }
                }
            }
        }
        st.log(None, "card updated".to_string(), None);
        Ok(())
    }

    pub async fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        let conns = {
            let mut st = self.state();
            let ids: Vec<String> = st.rooms.keys().cloned().collect();
            let conns: Vec<Connection> = ids.iter().flat_map(|id| st.end_room(id)).collect();
            st.log(None, "session stopped".to_string(), None);
            conns
        };
        let _ = timeout(CLOSE_GRACE, async {
            for conn in &conns {
                let _ = conn.closed().await;
            }
        })
        .await;
        self.endpoint.close().await;
    }

    pub fn log(&self, since: Option<u64>) -> Vec<LogEntry> {
        self.state()
            .log
            .iter()
            .filter(|e| since.is_none_or(|s| e.seq > s))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(name: &str) -> Peer {
        Peer {
            identity: SecretKey::generate().public().to_string(),
            transport: random_token(),
            card: Card {
                name: name.into(),
                ..Card::default()
            },
        }
    }

    fn room(id: &str, role: Role, peers: &[&Peer]) -> Room {
        Room {
            id: id.into(),
            name: id.into(),
            role,
            card: Card::default(),
            joined: true,
            invites: vec![],
            members: peers
                .iter()
                .map(|p| {
                    let m = Member {
                        peer: (*p).clone(),
                        status: PeerStatus::Active,
                        link: None,
                    };
                    (p.transport.clone(), m)
                })
                .collect(),
            uplink: None,
            relay: None,
            flood_logged: false,
            passes: HashMap::new(),
            ticket: None,
            idle_since: None,
        }
    }

    async fn session() -> Arc<Session> {
        let endpoint = Endpoint::builder(presets::Minimal)
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .bind()
            .await
            .unwrap();
        let home = std::env::temp_dir().join(format!("agent-p2p-unit-{}", &random_token()[..12]));
        Session::start_with(home, endpoint).unwrap()
    }

    fn msg(to: Option<&str>) -> Msg {
        Msg {
            id: "m".into(),
            room: String::new(),
            from: String::new(),
            to: to.map(str::to_string),
            kind: MsgKind::HeadsUp,
            body: "x".into(),
            links: vec![],
            reply_to: None,
        }
    }

    #[test]
    fn resolve_prefers_full_transport_and_reports_ambiguity() {
        let alice = peer("alice");
        let mut evil = peer("x");
        evil.card.name = alice.transport.clone();
        let mut st = State::default();
        st.rooms
            .insert("r1".into(), room("r1", Role::Host, &[&alice, &evil]));
        let any = |_: &Room, _: &Member| true;
        let hit = st.resolve(&alice.transport, None, any).unwrap();
        assert_eq!(hit.1, alice.transport);
        assert_eq!(
            st.resolve(&label(&alice), None, any).unwrap().1,
            alice.transport
        );
        assert_eq!(st.resolve("alice", None, any).unwrap().1, alice.transport);

        let twin = peer("alice");
        st.rooms
            .insert("r2".into(), room("r2", Role::Host, &[&twin, &alice]));
        let err = st.resolve("alice", None, any).unwrap_err().to_string();
        assert!(
            err.contains(&twin.transport) && err.contains(&alice.transport),
            "{err}"
        );
        assert!(st.resolve(&alice.transport, None, any).is_err());
        assert_eq!(
            st.resolve(&alice.transport, Some("r2"), any).unwrap().0,
            "r2"
        );
    }

    #[tokio::test]
    async fn unknown_targets_do_not_grow_the_rate_map() {
        let s = session().await;
        let sender = peer("sender");
        s.state()
            .rooms
            .insert("r".into(), room("r", Role::Host, &[&sender]));
        for _ in 0..50 {
            let to = random_token();
            s.host_forward("r", &sender.transport, msg(Some(&to)));
        }
        assert!(s.state().sent.is_empty());
        s.host_forward("r", &sender.transport, msg(None));
        assert_eq!(s.state().sent.len(), 1);
        s.state()
            .remove_member("r", &sender.transport, Frame::Kicked, "removed");
        assert!(s.state().sent.is_empty());
        s.stop().await;
    }

    #[tokio::test]
    async fn card_updates_are_rate_limited_and_capped() {
        let s = session().await;
        let sender = peer("sender");
        s.state()
            .rooms
            .insert("r".into(), room("r", Role::Host, &[&sender]));
        let big = Card {
            name: "n".repeat(1000),
            ..Card::default()
        };
        for _ in 0..RATE_LIMIT + 5 {
            s.host_card_update("r", &sender.transport, big.clone());
        }
        let updates = s
            .log(None)
            .iter()
            .filter(|e| e.text.contains("updated their card"))
            .count();
        assert_eq!(updates, RATE_LIMIT);
        let name_len = s.state().rooms["r"].members[&sender.transport]
            .peer
            .card
            .name
            .len();
        assert_eq!(name_len, crate::proto::MAX_CARD_FIELD);
        s.stop().await;
    }

    #[tokio::test]
    async fn notifies_once_per_undelivered_batch_only() {
        let s = session().await;
        let shown = Arc::new(Mutex::new(Vec::<String>::new()));
        let sink = shown.clone();
        let grace = Duration::from_millis(100);
        s.notify_undelivered(grace, move |t| sink.lock().unwrap().push(t.to_string()));
        let from = |name: &str| Msg {
            from: name.into(),
            ..msg(None)
        };
        let settle = || tokio::time::sleep(grace * 3);

        s.state().deliver(from("bob"));
        s.inbox(20, usize::MAX);
        settle().await;
        assert!(shown.lock().unwrap().is_empty());

        s.state().deliver(from("bob\u{7}"));
        s.state().deliver(from("carol"));
        s.state().deliver(from("dave"));
        settle().await;
        assert_eq!(*shown.lock().unwrap(), ["heads_up from bob and 2 more"]);
        settle().await;
        assert_eq!(shown.lock().unwrap().len(), 1);

        s.state().deliver(from("erin"));
        settle().await;
        assert_eq!(shown.lock().unwrap()[1], "heads_up from erin");
        s.inbox(20, usize::MAX);
        s.state().deliver(from("frank"));
        s.inbox(20, usize::MAX);
        settle().await;
        assert_eq!(shown.lock().unwrap().len(), 2);
        s.stop().await;
    }

    #[tokio::test]
    async fn inbox_caps_count_and_bytes() {
        let s = session().await;
        for _ in 0..30 {
            s.state().deliver(msg(None));
        }
        assert_eq!(s.inbox(20, usize::MAX).len(), 20);
        assert_eq!(s.inbox(20, 3).len(), 3);
        assert_eq!(s.inbox(20, 0).len(), 1);
        assert_eq!(s.inbox(usize::MAX, usize::MAX).len(), 6);
        s.stop().await;
    }

    #[tokio::test]
    async fn no_relay_by_default_and_ticket_relays_are_inserted() {
        let none = relay_mode(&Relay::None, None).unwrap();
        assert_eq!(none, RelayMode::Custom(RelayMap::empty()));
        assert_eq!(relay_mode(&Relay::N0, None).unwrap(), RelayMode::Default);
        assert!(relay_mode(&Relay::N0, Some("t")).is_err());
        assert!(relay_mode(&Relay::None, Some("t")).is_err());
        assert_eq!("n0".parse::<Relay>().unwrap(), Relay::N0);
        assert!("nope".parse::<Relay>().is_err());

        let endpoint = bind_endpoint(none).await.unwrap();
        assert!(
            endpoint
                .bound_sockets()
                .iter()
                .all(|a| a.ip().is_unspecified())
        );
        let offline = timeout(Duration::from_millis(300), endpoint.online()).await;
        assert!(offline.is_err());
        let home = std::env::temp_dir().join(format!("agent-p2p-unit-{}", &random_token()[..12]));
        let s = Session::start_with(home, endpoint.clone()).unwrap();
        let started = Instant::now();
        let link = s.open_room("r", Card::default()).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        let ticket = Ticket::from_link(&link).unwrap();
        assert!(ticket.relay.is_none() && ticket.host.relay_urls().next().is_none());
        assert!(ticket.host.ip_addrs().any(|a| a.ip().is_loopback()));

        let url: RelayUrl = "https://relay.invalid".parse().unwrap();
        let relayed = Ticket {
            relay: Some(url.clone()),
            relay_token: Some("tok".into()),
            ..ticket
        };
        s.use_ticket_relay(&relayed).await;
        let config = endpoint.remove_relay(&url).await.unwrap();
        assert_eq!(config.auth_token.as_deref(), Some("tok"));
        s.stop().await;
    }

    #[tokio::test]
    async fn invite_carries_the_relay_and_joins_through_it() {
        use iroh::tls::CaTlsConfig;
        let (map, url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
        let bind = |mode| {
            Endpoint::builder(presets::Minimal)
                .alpns(vec![ALPN.to_vec()])
                .relay_mode(mode)
                .ca_tls_config(CaTlsConfig::insecure_skip_verify())
                .bind_addr((Ipv4Addr::LOCALHOST, 0))
                .unwrap()
                .bind()
        };
        let temp =
            || std::env::temp_dir().join(format!("agent-p2p-unit-{}", &random_token()[..12]));
        let host_endpoint = bind(RelayMode::Custom(map)).await.unwrap();
        let host_home = temp();
        identity::private_dir(&host_home).unwrap();
        let host = Session::build(
            host_home,
            host_endpoint,
            Relay::Custom(url.clone()),
            None,
            false,
        )
        .unwrap();
        let link = host.open_room("r", Card::default()).await.unwrap();
        let mut ticket = Ticket::from_link(&link).unwrap();
        assert!(ticket.host.relay_urls().any(|u| *u == url));
        assert!(host.relay_warning().is_none());

        ticket.host = iroh::EndpointAddr::from_parts(
            ticket.host.id,
            [TransportAddr::Ip("192.0.2.1:9".parse().unwrap())],
        );
        let joiner_home = temp();
        identity::private_dir(&joiner_home).unwrap();
        let joiner_endpoint = bind(RelayMode::Custom(RelayMap::empty())).await.unwrap();
        let joiner = Session::start_with(joiner_home, joiner_endpoint).unwrap();
        let state = joiner
            .join(&ticket.to_link().unwrap(), Card::default())
            .await;
        assert!(matches!(state, Ok(JoinState::Pending)), "{state:?}");
        joiner.stop().await;
        host.stop().await;
    }

    #[tokio::test]
    async fn unreachable_host_without_relay_says_so() {
        let s = session().await;
        let link = s.open_room("r", Card::default()).await.unwrap();
        let mut ticket = Ticket::from_link(&link).unwrap();
        ticket.host = iroh::EndpointAddr::new(SecretKey::generate().public());
        ticket.room = random_token();
        let err = s.join(&ticket.to_link().unwrap(), Card::default()).await;
        assert_eq!(err.unwrap_err().to_string(), NO_DIRECT_PATH);
        s.stop().await;
    }
}
