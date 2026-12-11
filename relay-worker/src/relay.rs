use iroh_relay::http::ProtocolVersion;
use serde::{Deserialize, Serialize};
use worker::*;

use crate::proto::{self, Action, KEY_LEN, Key};

// ponytail: attachments cap at 16 KiB, so EndpointGone reaches at most this many peers per client
const MAX_SENT_TO: usize = 256;
// ponytail: one DO holds every socket, shard by key past this
const MAX_SOCKETS: usize = 256;
const HANDSHAKE_MS: u64 = 10_000;
const RATE_WINDOW_MS: u64 = 10_000;
const RATE_LIMIT: u32 = 10_000;

#[derive(Serialize, Deserialize)]
struct Conn {
    #[serde(with = "serde_bytes")]
    challenge: Vec<u8>,
    #[serde(with = "serde_bytes")]
    key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    sent_to: Vec<u8>,
    v2: bool,
    opened: u64,
    window: u64,
    count: u32,
}

#[derive(Deserialize)]
struct Head {
    #[serde(with = "serde_bytes")]
    key: Vec<u8>,
    opened: u64,
}

fn head(ws: &WebSocket) -> Option<Head> {
    ws.deserialize_attachment().ok().flatten()
}

fn conn(ws: &WebSocket) -> Option<Conn> {
    ws.deserialize_attachment().ok().flatten()
}

fn close(ws: &WebSocket, code: u16, reason: &str) -> Result<()> {
    ws.close(Some(code), Some(reason))
}

fn header(req: &Request, name: &str) -> Result<Option<String>> {
    req.headers().get(name)
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    match req.path().rsplit('/').next().unwrap_or_default() {
        "ping" => {
            let mut res = Response::empty()?;
            res.headers_mut().set("Access-Control-Allow-Origin", "*")?;
            Ok(res)
        }
        "generate_204" => {
            let mut res = Response::empty()?.with_status(204);
            let challenge = header(&req, "X-Iroh-Challenge")?.filter(|c| {
                !c.is_empty()
                    && c.len() < 64
                    && c.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            });
            if let Some(c) = challenge {
                res.headers_mut()
                    .set("X-Iroh-Response", &format!("response {c}"))?;
            }
            Ok(res)
        }
        "healthz" => Response::ok(r#"{"status":"ok"}"#),
        "relay" => {
            let expected = env.secret("RELAY_TOKEN").ok().map(|s| s.to_string());
            let auth = header(&req, "Authorization")?;
            if !proto::authorized(expected.as_deref(), auth.as_deref()) {
                return Response::error("unauthorized", 401);
            }
            // ponytail: one DO for all clients, shard by key if needed
            let stub = env
                .durable_object("RELAY")?
                .id_from_name("relay")?
                .get_stub()?;
            stub.fetch_with_request(req).await
        }
        _ => Response::error("not found", 404),
    }
}

#[durable_object]
pub struct Relay {
    state: State,
}

impl Relay {
    // ponytail: linear scan of every socket per datagram, keep a key -> socket map if clients grow
    fn find(&self, key: &[u8]) -> Option<WebSocket> {
        self.state
            .get_websockets()
            .into_iter()
            .find(|ws| head(ws).is_some_and(|h| h.key == key))
    }

    fn authenticate(&self, ws: &WebSocket, mut conn: Conn, msg: &[u8]) -> Result<()> {
        let key = conn
            .challenge
            .as_slice()
            .try_into()
            .ok()
            .and_then(|c| proto::verify_auth(c, msg));
        let Some(key) = key else {
            ws.send_with_bytes(proto::denies("signature invalid"))?;
            return close(ws, 1008, "signature invalid");
        };
        while let Some(old) = self.find(&key) {
            if let Some(mut old_conn) = self::conn(&old) {
                if old_conn.v2 {
                    let _ = old.send_with_bytes(proto::same_endpoint_connected());
                }
                old_conn.key.clear();
                old.serialize_attachment(old_conn)?;
            }
            let _ = close(&old, 1000, "same endpoint id connected");
        }
        conn.key = key.to_vec();
        ws.serialize_attachment(conn)?;
        ws.send_with_bytes(proto::confirms())
    }

    fn gone(&self, ws: &WebSocket) -> Result<()> {
        let Some(conn) = conn(ws) else {
            return Ok(());
        };
        let Ok(key) = Key::try_from(conn.key.as_slice()) else {
            return Ok(());
        };
        let gone = proto::endpoint_gone(&key);
        for dst in conn.sent_to.as_chunks::<KEY_LEN>().0 {
            if let Some(peer) = self.find(dst) {
                let _ = peer.send_with_bytes(&gone);
            }
        }
        Ok(())
    }
}

impl DurableObject for Relay {
    fn new(state: State, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        if header(&req, "Upgrade")?.as_deref() != Some("websocket") {
            return Response::error("expected a websocket upgrade", 400);
        }
        let offered = header(&req, "Sec-WebSocket-Protocol")?.unwrap_or_default();
        let Some(version) = proto::select_version(&offered) else {
            return Response::error("unsupported relay protocol", 426);
        };
        let now = Date::now().as_millis();
        let mut open = 0;
        for ws in self.state.get_websockets() {
            match head(&ws) {
                Some(h) if h.key.is_empty() && now.saturating_sub(h.opened) > HANDSHAKE_MS => {
                    let _ = close(&ws, 1008, "handshake timeout");
                }
                _ => open += 1,
            }
        }
        if open >= MAX_SOCKETS {
            return Response::error("relay full", 503);
        }
        let mut challenge = [0u8; 16];
        getrandom::fill(&mut challenge).map_err(|e| Error::RustError(e.to_string()))?;
        let pair = WebSocketPair::new()?;
        self.state.accept_web_socket(&pair.server);
        pair.server.serialize_attachment(Conn {
            challenge: challenge.to_vec(),
            key: vec![],
            sent_to: vec![],
            v2: version == ProtocolVersion::V2,
            opened: now,
            window: now,
            count: 0,
        })?;
        pair.server.send_with_bytes(proto::challenge(&challenge))?;
        let mut res = Response::from_websocket(pair.client)?;
        res.headers_mut()
            .set("Sec-WebSocket-Protocol", version.to_str())?;
        Ok(res)
    }

    async fn websocket_message(
        &self,
        ws: WebSocket,
        message: WebSocketIncomingMessage,
    ) -> Result<()> {
        let (Some(mut conn), WebSocketIncomingMessage::Binary(msg)) = (conn(&ws), message) else {
            return close(&ws, 1003, "binary frames only");
        };
        if msg.len() > proto::MAX_PACKET_SIZE {
            return close(&ws, 1009, "frame too large");
        }
        let now = Date::now().as_millis();
        if now.saturating_sub(conn.window) > RATE_WINDOW_MS {
            conn.window = now;
            conn.count = 0;
        }
        conn.count += 1;
        if conn.count > RATE_LIMIT {
            return close(&ws, 1008, "rate limit");
        }
        ws.serialize_attachment(&conn)?;
        let Ok(src) = Key::try_from(conn.key.as_slice()) else {
            return self.authenticate(&ws, conn, &msg);
        };
        match proto::from_client(&src, &msg) {
            Ok(Action::Forward(dst, frame)) => {
                let Some(peer) = self.find(&dst) else {
                    return Ok(());
                };
                let _ = peer.send_with_bytes(frame);
                let known = conn.sent_to.as_chunks::<KEY_LEN>().0.contains(&dst);
                if !known && conn.sent_to.len() < MAX_SENT_TO * KEY_LEN {
                    conn.sent_to.extend_from_slice(&dst);
                    ws.serialize_attachment(conn)?;
                }
                Ok(())
            }
            Ok(Action::Reply(frame)) => ws.send_with_bytes(frame),
            Ok(Action::Ignore) => Ok(()),
            Err(reason) => close(&ws, 1002, reason),
        }
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        _code: usize,
        _reason: String,
        _was_clean: bool,
    ) -> Result<()> {
        self.gone(&ws)
    }

    async fn websocket_error(&self, ws: WebSocket, _error: Error) -> Result<()> {
        self.gone(&ws)
    }
}
