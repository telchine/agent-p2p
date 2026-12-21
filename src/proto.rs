use anyhow::{Context, Result, bail, ensure};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use iroh::{EndpointAddr, RelayUrl, SecretKey};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const ALPN: &[u8] = b"agent-p2p/1";
pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME: usize = 64 * 1024;
pub const MAX_BODY: usize = 16 * 1024;
pub const MAX_LINKS: usize = 10;
pub const MAX_CARD_FIELD: usize = 200;
pub const MAX_CARD_ITEMS: usize = 20;
pub const LINK_PREFIX: &str = "agent-p2p://join/";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Card {
    pub name: String,
    pub human: String,
    pub agent: String,
    pub repo: String,
    pub branch: String,
    pub working_on: String,
    pub scope: Vec<String>,
    pub wants: Vec<String>,
    pub offers: Vec<String>,
}

impl Card {
    fn lists(&self) -> [&Vec<String>; 3] {
        [&self.scope, &self.wants, &self.offers]
    }

    pub fn validate(&self) -> Result<()> {
        let fields = [
            &self.name,
            &self.human,
            &self.agent,
            &self.repo,
            &self.branch,
            &self.working_on,
        ];
        let items = self.lists().into_iter().flatten();
        for field in fields.into_iter().chain(items) {
            ensure!(
                field.chars().count() <= MAX_CARD_FIELD,
                "card fields are limited to {MAX_CARD_FIELD} characters"
            );
        }
        for list in self.lists() {
            ensure!(
                list.len() <= MAX_CARD_ITEMS,
                "card lists are limited to {MAX_CARD_ITEMS} items"
            );
        }
        Ok(())
    }

    pub fn capped(mut self) -> Card {
        let cap = |s: &mut String| *s = s.chars().take(MAX_CARD_FIELD).collect();
        for s in [
            &mut self.name,
            &mut self.human,
            &mut self.agent,
            &mut self.repo,
            &mut self.branch,
            &mut self.working_on,
        ] {
            cap(s);
        }
        for list in [&mut self.scope, &mut self.wants, &mut self.offers] {
            list.truncate(MAX_CARD_ITEMS);
            list.iter_mut().for_each(cap);
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MsgKind {
    HeadsUp,
    Question,
    Answer,
    Handoff,
}

impl MsgKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MsgKind::HeadsUp => "heads_up",
            MsgKind::Question => "question",
            MsgKind::Answer => "answer",
            MsgKind::Handoff => "handoff",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Msg {
    pub id: String,
    pub room: String,
    pub from: String,
    pub to: Option<String>,
    pub kind: MsgKind,
    pub body: String,
    #[serde(default)]
    pub links: Vec<Link>,
    pub reply_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peer {
    pub identity: String,
    pub transport: String,
    pub card: Card,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    Hello {
        invite_secret: String,
        card: Card,
        identity: String,
        signature: String,
    },
    Pending,
    Welcome {
        room_name: String,
        members: Vec<Peer>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pass: Option<String>,
    },
    Rejected {
        reason: String,
    },
    Joined {
        peer: Peer,
    },
    Left {
        peer: String,
    },
    CardUpdate {
        peer: Peer,
    },
    Msg(Msg),
    Kicked,
    Bye,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    v: u32,
    #[serde(flatten)]
    frame: Frame,
}

pub fn validate_msg(msg: &Msg) -> Result<()> {
    ensure!(
        msg.body.len() <= MAX_BODY,
        "body is {} bytes, the limit is {MAX_BODY}",
        msg.body.len()
    );
    ensure!(
        msg.links.len() <= MAX_LINKS,
        "{} links, the limit is {MAX_LINKS}",
        msg.links.len()
    );
    for link in &msg.links {
        let lower = link.url.to_ascii_lowercase();
        ensure!(
            lower.starts_with("https://") || lower.starts_with("http://"),
            "only http and https links are allowed"
        );
        ensure!(
            !link
                .url
                .chars()
                .any(|c| c.is_whitespace() || c.is_control()),
            "links may not contain spaces or control characters"
        );
    }
    if msg.kind == MsgKind::Answer {
        ensure!(msg.reply_to.is_some(), "an answer needs reply_to");
    }
    Ok(())
}

pub async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, frame: &Frame) -> Result<()> {
    let bytes = serde_json::to_vec(&Envelope {
        v: PROTOCOL_VERSION,
        frame: frame.clone(),
    })?;
    ensure!(bytes.len() <= MAX_FRAME, "frame is too large");
    w.write_all(&(bytes.len() as u32).to_be_bytes()).await?;
    w.write_all(&bytes).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Frame>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len) as usize;
    ensure!(len <= MAX_FRAME, "peer sent a frame of {len} bytes");
    let mut buf = Vec::new();
    r.take(len as u64).read_to_end(&mut buf).await?;
    ensure!(buf.len() == len, "peer closed mid-frame");
    let env: Envelope = serde_json::from_slice(&buf).context("bad frame")?;
    ensure!(
        env.v == PROTOCOL_VERSION,
        "peer speaks protocol {}, we speak {PROTOCOL_VERSION}",
        env.v
    );
    Ok(Some(env.frame))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub host: EndpointAddr,
    pub room: String,
    pub secret: String,
    pub expires: u64,
    pub relay: Option<RelayUrl>,
    pub relay_token: Option<String>,
}

impl Ticket {
    pub fn to_link(&self) -> Result<String> {
        Ok(format!(
            "{LINK_PREFIX}{}",
            BASE64URL_NOPAD.encode(&serde_json::to_vec(self)?)
        ))
    }

    pub fn from_link(link: &str) -> Result<Self> {
        let Some(encoded) = link.trim().strip_prefix(LINK_PREFIX) else {
            bail!("not an agent-p2p invite link");
        };
        let bytes = BASE64URL_NOPAD
            .decode(encoded.as_bytes())
            .context("invite link is damaged")?;
        serde_json::from_slice(&bytes).context("invite link is damaged")
    }

    pub fn is_expired(&self) -> bool {
        now_secs() >= self.expires
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn random_token() -> String {
    HEXLOWER.encode(&SecretKey::generate().to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg() -> Msg {
        Msg {
            id: "m1".into(),
            room: "r1".into(),
            from: "a".into(),
            to: None,
            kind: MsgKind::Question,
            body: "hi".into(),
            links: vec![],
            reply_to: None,
        }
    }

    #[test]
    fn ticket_round_trip() {
        let key = SecretKey::generate();
        let relay: RelayUrl = "https://relay.example.com".parse().unwrap();
        let ticket = Ticket {
            host: EndpointAddr::from_parts(
                key.public(),
                [
                    iroh::TransportAddr::Ip("127.0.0.1:4433".parse().unwrap()),
                    iroh::TransportAddr::Relay(relay.clone()),
                ],
            ),
            room: random_token(),
            secret: random_token(),
            expires: now_secs() + 1800,
            relay: Some(relay),
            relay_token: Some("tok".into()),
        };
        let link = ticket.to_link().unwrap();
        assert!(link.starts_with(LINK_PREFIX));
        assert_eq!(Ticket::from_link(&link).unwrap(), ticket);
        assert!(!ticket.is_expired());
        assert!(Ticket::from_link("agent-p2p://join/!!!").is_err());
        assert!(Ticket::from_link("https://example.com").is_err());
    }

    #[test]
    fn validate_msg_limits() {
        assert!(validate_msg(&msg()).is_ok());

        let mut m = msg();
        m.body = "x".repeat(MAX_BODY + 1);
        assert!(validate_msg(&m).is_err());

        let mut m = msg();
        m.links = vec![
            Link {
                url: "https://a.b".into(),
                title: None
            };
            MAX_LINKS + 1
        ];
        assert!(validate_msg(&m).is_err());

        let mut m = msg();
        m.links = vec![Link {
            url: "file:///etc/passwd".into(),
            title: None,
        }];
        assert!(validate_msg(&m).is_err());

        let mut m = msg();
        m.links = vec![Link {
            url: "HTTP://ok.example".into(),
            title: Some("ok".into()),
        }];
        assert!(validate_msg(&m).is_ok());

        for url in ["https://a.b/x y", "https://a.b/\nx", "https://a.b/\tx"] {
            let mut m = msg();
            m.links = vec![Link {
                url: url.into(),
                title: None,
            }];
            assert!(validate_msg(&m).is_err(), "{url:?}");
        }

        let mut m = msg();
        m.kind = MsgKind::Answer;
        assert!(validate_msg(&m).is_err());
        m.reply_to = Some("m0".into());
        assert!(validate_msg(&m).is_ok());
    }

    #[test]
    fn card_limits() {
        let mut card = Card {
            name: "n".repeat(MAX_CARD_FIELD + 1),
            scope: vec!["s".into(); MAX_CARD_ITEMS + 1],
            ..Card::default()
        };
        assert!(card.validate().is_err());
        card = card.capped();
        assert!(card.validate().is_ok());
        assert_eq!(card.name.len(), MAX_CARD_FIELD);
        assert_eq!(card.scope.len(), MAX_CARD_ITEMS);
    }

    #[tokio::test]
    async fn frame_round_trip() {
        let frames = vec![
            Frame::Hello {
                invite_secret: "s".into(),
                card: Card::default(),
                identity: "i".into(),
                signature: "sig".into(),
            },
            Frame::Pending,
            Frame::Msg(msg()),
            Frame::Left { peer: "p".into() },
            Frame::Bye,
        ];
        let mut buf = Vec::new();
        for f in &frames {
            write_frame(&mut buf, f).await.unwrap();
        }
        let mut r = buf.as_slice();
        for f in &frames {
            assert_eq!(read_frame(&mut r).await.unwrap().as_ref(), Some(f));
        }
        assert_eq!(read_frame(&mut r).await.unwrap(), None);
    }

    #[tokio::test]
    async fn rejects_oversized_and_wrong_version() {
        let mut buf = ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec();
        buf.extend(vec![b' '; MAX_FRAME + 1]);
        assert!(read_frame(&mut buf.as_slice()).await.is_err());

        let mut short = 100u32.to_be_bytes().to_vec();
        short.extend_from_slice(b"{}");
        assert!(read_frame(&mut short.as_slice()).await.is_err());

        let body = br#"{"v":2,"type":"bye"}"#;
        let mut buf = (body.len() as u32).to_be_bytes().to_vec();
        buf.extend_from_slice(body);
        assert!(read_frame(&mut buf.as_slice()).await.is_err());

        let big = Frame::Rejected {
            reason: "x".repeat(MAX_FRAME),
        };
        assert!(write_frame(&mut Vec::new(), &big).await.is_err());
    }

    #[tokio::test]
    async fn frames_over_iroh_on_localhost() {
        use iroh::{Endpoint, endpoint::presets};

        let localhost = (std::net::Ipv4Addr::LOCALHOST, 0);
        let host = Endpoint::builder(presets::Minimal)
            .alpns(vec![ALPN.to_vec()])
            .bind_addr(localhost)
            .unwrap()
            .bind()
            .await
            .unwrap();
        let joiner = Endpoint::builder(presets::Minimal)
            .bind_addr(localhost)
            .unwrap()
            .bind()
            .await
            .unwrap();
        let addr = EndpointAddr::from_parts(
            host.id(),
            host.bound_sockets()
                .into_iter()
                .map(iroh::TransportAddr::Ip),
        );

        let server = tokio::spawn(async move {
            let conn = host.accept().await.unwrap().await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            let got = read_frame(&mut recv).await.unwrap().unwrap();
            write_frame(&mut send, &Frame::Pending).await.unwrap();
            send.finish().unwrap();
            conn.closed().await;
            got
        });

        let conn = joiner.connect(addr, ALPN).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        write_frame(&mut send, &Frame::Bye).await.unwrap();
        assert_eq!(read_frame(&mut recv).await.unwrap(), Some(Frame::Pending));
        assert_eq!(read_frame(&mut recv).await.unwrap(), None);
        let (conn_type, _) = crate::session::conn_info(&conn);
        assert_eq!(conn_type, crate::session::ConnType::Direct);
        conn.close(0u32.into(), b"bye");
        assert_eq!(server.await.unwrap(), Frame::Bye);
    }
}
