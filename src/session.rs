use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use iroh::endpoint::{Connection, Incoming, RecvStream, SendStream, presets};
use iroh::{
    Endpoint, EndpointAddr, PublicKey, RelayConfig, RelayMode, RelayUrl, SecretKey, TransportAddr,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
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
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_GRACE: Duration = Duration::from_secs(3);
const ONLINE_WAIT: Duration = Duration::from_secs(10);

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

pub struct Session {
    id: String,
    socket: PathBuf,
    home: PathBuf,
    identity: SecretKey,
    endpoint: Endpoint,
    relay: Option<RelayOpts>,
    direct_only: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    rooms: HashMap<String, Room>,
    unread: VecDeque<Msg>,
    log: VecDeque<LogEntry>,
    next_seq: u64,
    sent: HashMap<String, VecDeque<Instant>>,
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
    tx: mpsc::UnboundedSender<Frame>,
}

impl PeerLink {
    fn same(&self, other: &PeerLink) -> bool {
        self.tx.same_channel(&other.tx)
    }
}

fn spawn_link(conn: Connection, mut send: SendStream) -> PeerLink {
    let (tx, mut rx) = mpsc::unbounded_channel::<Frame>();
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

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | '"'))
        .take(64)
        .collect()
}

fn short(transport: &str) -> &str {
    transport.get(..10).unwrap_or(transport)
}

fn label(peer: &Peer) -> String {
    let name = clean(&peer.card.name);
    let name = if name.is_empty() {
        "anonymous"
    } else {
        name.as_str()
    };
    format!("{name} ({})", short(&peer.transport))
}

fn broadcast(room: &Room, frame: &Frame, except: Option<&str>) {
    for m in room.members.values() {
        if m.status != PeerStatus::Active || Some(m.peer.transport.as_str()) == except {
            continue;
        }
        if let Some(link) = &m.link {
            let _ = link.tx.send(frame.clone());
        }
    }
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
                    peer: p.clone(),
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
            format!("{} -> you: {:?}", msg.from, msg.kind),
            Some(msg.clone()),
        );
        self.unread.push_back(msg);
        if self.unread.len() > UNREAD_KEEP {
            self.unread.pop_front();
        }
    }

    fn rate_ok(&mut self, key: &str) -> bool {
        let now = Instant::now();
        let stamps = self.sent.entry(key.to_string()).or_default();
        while stamps
            .front()
            .is_some_and(|t| now.duration_since(*t) >= RATE_WINDOW)
        {
            stamps.pop_front();
        }
        stamps.len() < RATE_LIMIT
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
        want: impl Fn(&Room, &Member) -> bool,
    ) -> Result<(String, String)> {
        ensure!(!query.is_empty(), "name a peer");
        let mut hits = Vec::new();
        for room in self.rooms.values() {
            for m in room.members.values().filter(|m| want(room, m)) {
                let t = &m.peer.transport;
                if t == query {
                    return Ok((room.id.clone(), t.clone()));
                }
                if m.peer.card.name == query || m.peer.identity == query || t.starts_with(query) {
                    hits.push((room.id.clone(), t.clone(), label(&m.peer)));
                }
            }
        }
        match hits.len() {
            0 => bail!("no peer matches {query}"),
            1 => {
                let (room, transport, _) = hits.remove(0);
                Ok((room, transport))
            }
            _ => {
                let names: Vec<String> = hits.into_iter().map(|h| h.2).collect();
                bail!(
                    "{query} matches several peers ({}); use a longer transport id",
                    names.join(", ")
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

    fn remove_member(&mut self, room_id: &str, transport: &str, frame: Frame, verb: &str) {
        let Some(room) = self.rooms.get_mut(room_id) else {
            return;
        };
        let Some(m) = room.members.remove(transport) else {
            return;
        };
        if let Some(link) = &m.link {
            let _ = link.tx.send(frame);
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
            let _ = link.tx.send(Frame::Bye);
            conns.push(link.conn.clone());
        }
        let text = match room.role {
            Role::Host => format!("closed room {}", room.name),
            Role::Member => format!("left room {}", room.name),
        };
        self.log(Some(&room.name), text, None);
        conns
    }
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

async fn accept_loop(session: Weak<Session>, endpoint: Endpoint) {
    while let Some(incoming) = endpoint.accept().await {
        let Some(session) = session.upgrade() else {
            break;
        };
        tokio::spawn(async move {
            if let Err(e) = session.clone().host_conn(incoming).await {
                session
                    .state()
                    .log(None, format!("incoming connection failed: {e:#}"), None);
            }
        });
    }
}

impl Session {
    pub async fn start(relay: Option<RelayOpts>) -> Result<Arc<Session>> {
        let home = identity::home()?;
        let endpoint = bind_endpoint(relay.as_ref()).await?;
        Self::build(home, endpoint, relay, false)
    }

    pub fn start_with(home: PathBuf, endpoint: Endpoint) -> Result<Arc<Session>> {
        identity::private_dir(&home)?;
        Self::build(home, endpoint, None, true)
    }

    fn build(
        home: PathBuf,
        endpoint: Endpoint,
        relay: Option<RelayOpts>,
        direct_only: bool,
    ) -> Result<Arc<Session>> {
        let identity = identity::load_or_create(&home)?;
        let mut id = random_token();
        id.truncate(12);
        let session = Arc::new(Session {
            socket: crate::ctl::socket_path(&home, &id),
            id,
            home,
            identity,
            endpoint: endpoint.clone(),
            relay,
            direct_only,
            state: Mutex::new(State::default()),
        });
        tokio::spawn(accept_loop(Arc::downgrade(&session), endpoint));
        Ok(session)
    }

    pub fn id(&self) -> &str {
        &self.id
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

    pub async fn open_room(&self, name: &str, card: Card) -> Result<String> {
        let name = clean(name.trim());
        ensure!(!name.is_empty(), "a room needs a name");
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
                },
            );
            st.log(Some(&name), format!("opened room {name}"), None);
        }
        self.invite(&id).await
    }

    pub async fn invite(&self, room: &str) -> Result<String> {
        let (room_id, secret, expires) = {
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
            (id, secret, expires)
        };
        let host = if self.direct_only {
            EndpointAddr::from_parts(
                self.endpoint.id(),
                self.endpoint
                    .bound_sockets()
                    .into_iter()
                    .map(TransportAddr::Ip),
            )
        } else {
            let _ = timeout(ONLINE_WAIT, self.endpoint.online()).await;
            self.endpoint.addr()
        };
        Ticket {
            host,
            room: room_id,
            secret,
            expires,
            relay: self.relay.as_ref().map(|r| r.url.clone()),
            relay_token: self.relay.as_ref().and_then(|r| r.token.clone()),
        }
        .to_link()
    }

    async fn host_conn(self: Arc<Self>, incoming: Incoming) -> Result<()> {
        let conn = timeout(HANDSHAKE_TIMEOUT, incoming)
            .await
            .context("handshake timed out")??;
        let transport = conn.remote_id().to_string();
        let (send, mut recv) = timeout(HANDSHAKE_TIMEOUT, conn.accept_bi())
            .await
            .context("peer opened no stream")??;
        let hello = timeout(HANDSHAKE_TIMEOUT, read_frame(&mut recv))
            .await
            .context("peer sent no hello")??;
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
            let _ = link.tx.send(Frame::Rejected {
                reason: reason.to_string(),
            });
        };
        if let Err(e) = identity::verify_binding(&claimed, &card, &transport, &signature) {
            reject("the card signature does not match");
            return Err(e);
        }
        let claimed = claimed.parse::<PublicKey>()?.to_string();
        let known = identity::is_known(&self.home, &claimed).unwrap_or(false);
        let peer = Peer {
            identity: claimed,
            transport: transport.clone(),
            card,
        };
        let (room_id, expires) = {
            let mut st = self.state();
            let Some((room_id, expires)) = st.take_invite(&invite_secret) else {
                reject("this invite is not valid or was already used");
                return Ok(());
            };
            if expires <= now_secs() {
                reject("this invite has expired");
                return Ok(());
            }
            let Some(room) = st.rooms.get_mut(&room_id) else {
                reject("the room is closed");
                return Ok(());
            };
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
                let _ = link.tx.send(Frame::Pending);
                st.log(
                    Some(&name),
                    format!(
                        "{} wants to join {name}. Approve with: agent-p2p approve {}",
                        label(&peer),
                        short(&transport)
                    ),
                    None,
                );
            }
            (room_id, expires)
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
        let mut members = vec![host];
        members.extend(
            room.members
                .values()
                .filter(|m| m.status == PeerStatus::Active && m.peer.transport != transport)
                .map(|m| m.peer.clone()),
        );
        if let Some(link) = link {
            let _ = link.tx.send(Frame::Welcome {
                room_name: room.name.clone(),
                members,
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
            st.log(
                Some(&room_name),
                format!("dropped a message from {from}: {e}"),
                None,
            );
            return;
        }
        let key = format!("{sender}>{}", msg.to.as_deref().unwrap_or("all"));
        if !st.rate_ok(&key) {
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
        let Some(room) = st.rooms.get(room_id) else {
            return;
        };
        let to_me = match msg.to.as_deref() {
            None => {
                broadcast(room, &Frame::Msg(msg.clone()), Some(sender));
                true
            }
            Some(to) if to == me => true,
            Some(to) => {
                let target = room
                    .members
                    .get(to)
                    .filter(|m| m.status == PeerStatus::Active && to != sender);
                let to_label = target.map(|m| label(&m.peer));
                let link = target.and_then(|m| m.link.clone());
                let (Some(link), Some(to_label)) = (link, to_label) else {
                    st.log(
                        Some(&room_name),
                        format!("dropped a message from {} to an unknown peer", msg.from),
                        None,
                    );
                    return;
                };
                let _ = link.tx.send(Frame::Msg(msg.clone()));
                let text = format!("{} -> {to_label}: {:?}", msg.from, msg.kind);
                st.log(Some(&room_name), text, Some(msg.clone()));
                false
            }
        };
        if to_me {
            st.deliver(msg);
        }
    }

    fn host_card_update(&self, room_id: &str, transport: &str, card: Card) {
        let mut st = self.state();
        let Some(room) = st.rooms.get_mut(room_id) else {
            return;
        };
        let Some(member) = room
            .members
            .get_mut(transport)
            .filter(|m| m.status == PeerStatus::Active)
        else {
            return;
        };
        member.peer.card = card;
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

    pub async fn join(self: &Arc<Self>, link: &str, card: Card) -> Result<JoinState> {
        let ticket = Ticket::from_link(link)?;
        ensure!(
            !ticket.is_expired(),
            "this invite has expired; ask the host for a new one"
        );
        let already = self.state().rooms.contains_key(&ticket.room);
        ensure!(!already, "you are already in this room");
        if let Some(url) = &ticket.relay {
            let mut config = RelayConfig::from(url.clone());
            if let Some(token) = &ticket.relay_token {
                config = config.with_auth_token(token.clone());
            }
            self.endpoint
                .insert_relay(url.clone(), Arc::new(config))
                .await;
        }
        let conn = self
            .endpoint
            .connect(ticket.host.clone(), ALPN)
            .await
            .context("could not reach the host")?;
        let (send, mut recv) = conn.open_bi().await?;
        let link = spawn_link(conn.clone(), send);
        let signature = identity::sign_binding(&self.identity, &card, &self.transport())?;
        let _ = link.tx.send(Frame::Hello {
            invite_secret: ticket.secret.clone(),
            card: card.clone(),
            identity: self.identity.public().to_string(),
            signature,
        });
        let first = timeout(HANDSHAKE_TIMEOUT, read_frame(&mut recv))
            .await
            .context("the host did not answer")??;
        let state = match first {
            Some(Frame::Pending) => JoinState::Pending,
            Some(Frame::Welcome { room_name, members }) => JoinState::Joined { room_name, members },
            Some(Frame::Rejected { reason }) => {
                conn.close(0u32.into(), b"rejected");
                return Ok(JoinState::Rejected { reason });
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
            let name = room.name.clone();
            let mut st = self.state();
            st.rooms.insert(ticket.room.clone(), room);
            st.log(Some(&name), text, None);
        }
        tokio::spawn(self.clone().member_read(ticket.room, link, recv));
        Ok(state)
    }

    async fn member_read(self: Arc<Self>, room_id: String, link: PeerLink, mut recv: RecvStream) {
        let reason = loop {
            let frame = match read_frame(&mut recv).await {
                Ok(Some(frame)) => frame,
                Ok(None) => break "the host closed the connection".to_string(),
                Err(e) => break format!("connection to the host lost: {e}"),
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
            match frame {
                Frame::Welcome { room_name, members } => {
                    apply_welcome(room, &room_name, &members);
                    let name = room.name.clone();
                    st.log(Some(&name), format!("joined room {name}"), None);
                }
                Frame::Joined { peer } => {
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
                        st.log(Some(&name), format!("{} left", label(&m.peer)), None);
                    }
                }
                Frame::CardUpdate { peer } => {
                    if let Some(m) = room.members.get_mut(&peer.transport) {
                        m.peer.card = peer.card;
                        let text = format!("{} updated their card", label(&m.peer));
                        st.log(Some(&name), text, None);
                    }
                }
                Frame::Msg(mut msg) => {
                    if validate_msg(&msg).is_ok() {
                        msg.room = name;
                        st.deliver(msg);
                    }
                }
                Frame::Rejected { reason } => {
                    break format!("the host declined: {}", clean(&reason));
                }
                Frame::Kicked => break "you were removed by the host".to_string(),
                Frame::Bye => break "the host closed the room".to_string(),
                _ => {}
            }
        };
        link.conn.close(0u32.into(), b"bye");
        let mut st = self.state();
        let current = st
            .rooms
            .get(&room_id)
            .and_then(|r| r.uplink.as_ref())
            .is_some_and(|l| l.same(&link));
        if !current {
            return;
        }
        if let Some(room) = st.rooms.remove(&room_id) {
            st.log(Some(&room.name), reason, None);
        }
    }

    pub async fn approve(&self, peer: &str, remember: bool) -> Result<()> {
        let joiner = {
            let mut st = self.state();
            let (room_id, transport) = st
                .resolve(peer, |r, m| {
                    r.role == Role::Host && m.status == PeerStatus::Pending
                })
                .with_context(|| format!("no waiting peer matches {peer}"))?;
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
            .resolve(peer, |r, m| {
                r.role == Role::Host && m.status == PeerStatus::Pending
            })
            .with_context(|| format!("no waiting peer matches {peer}"))?;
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
            .resolve(peer, |r, _| r.role == Role::Host)
            .with_context(|| format!("no peer in a room you host matches {peer}"))?;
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

    pub async fn leave(&self, room: &str) -> Result<()> {
        let mut st = self.state();
        let id = st.find_room(room)?;
        st.end_room(&id);
        Ok(())
    }

    pub async fn send(
        &self,
        to: &str,
        kind: MsgKind,
        body: String,
        links: Vec<Link>,
        reply_to: Option<String>,
    ) -> Result<Vec<String>> {
        let mut st = self.state();
        let targets: Vec<(String, Option<String>)> = if to == "all" {
            st.rooms
                .values()
                .filter(|r| r.joined)
                .map(|r| (r.id.clone(), None))
                .collect()
        } else {
            let (room, transport) =
                st.resolve(to, |r, m| r.joined && m.status == PeerStatus::Active)?;
            vec![(room, Some(transport))]
        };
        ensure!(!targets.is_empty(), "you are not in any room yet");
        let key = |room_id: &str, target: &Option<String>| {
            target.clone().unwrap_or_else(|| format!("all@{room_id}"))
        };
        for (room_id, target) in &targets {
            if !st.rate_ok(&key(room_id.as_str(), target)) {
                return Err(rate_error(target.as_deref().map(short).unwrap_or("all")));
            }
        }
        let mut ids = Vec::new();
        for (room_id, target) in targets {
            let Some(room) = st.rooms.get(&room_id) else {
                continue;
            };
            let mut id = random_token();
            id.truncate(12);
            let msg = Msg {
                id: id.clone(),
                room: room.name.clone(),
                from: label(&self.self_peer(&room.card)),
                to: target.clone(),
                kind,
                body: body.clone(),
                links: links.clone(),
                reply_to: reply_to.clone(),
            };
            validate_msg(&msg)?;
            let frame = Frame::Msg(msg.clone());
            match (room.role, &target) {
                (Role::Host, Some(t)) => {
                    if let Some(link) = room.members.get(t).and_then(|m| m.link.as_ref()) {
                        let _ = link.tx.send(frame);
                    }
                }
                (Role::Host, None) => broadcast(room, &frame, None),
                (Role::Member, _) => {
                    if let Some(link) = &room.uplink {
                        let _ = link.tx.send(frame);
                    }
                }
            }
            let to_label = target
                .as_ref()
                .and_then(|t| room.members.get(t))
                .map(|m| label(&m.peer))
                .unwrap_or_else(|| "all".to_string());
            let name = room.name.clone();
            st.record_sent(&key(room_id.as_str(), &target));
            st.log(
                Some(&name),
                format!("you -> {to_label}: {kind:?}"),
                Some(msg),
            );
            ids.push(id);
        }
        Ok(ids)
    }

    pub fn inbox(&self) -> Vec<Msg> {
        self.state().unread.drain(..).collect()
    }

    pub fn peek_unread(&self) -> Vec<Msg> {
        self.state().unread.iter().cloned().collect()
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
        }
    }

    pub async fn update_card(&self, card: Card) -> Result<()> {
        let peer = self.self_peer(&card);
        let mut st = self.state();
        for room in st.rooms.values_mut() {
            room.card = card.clone();
            let frame = Frame::CardUpdate { peer: peer.clone() };
            match room.role {
                Role::Host => broadcast(room, &frame, None),
                Role::Member => {
                    if let Some(link) = &room.uplink {
                        let _ = link.tx.send(frame);
                    }
                }
            }
        }
        st.log(None, "card updated".to_string(), None);
        Ok(())
    }

    pub async fn stop(&self) {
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
