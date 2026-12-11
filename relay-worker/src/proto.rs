use iroh_base::{PublicKey, Signature};
use iroh_relay::http::ProtocolVersion;
use iroh_relay::protos::common::FrameType;

pub use iroh_relay::MAX_PACKET_SIZE;

pub const KEY_LEN: usize = 32;
pub type Key = [u8; KEY_LEN];

const CHALLENGE_CONTEXT: &str = "iroh-relay handshake v1 challenge signature";
const SIGNATURE_LEN: u8 = 64;
const SAME_ENDPOINT_ID_CONNECTED: u8 = 1;

pub fn select_version(offered: &str) -> Option<ProtocolVersion> {
    offered
        .split(',')
        .filter_map(|p| ProtocolVersion::match_from_str(p.trim()))
        .filter(|v| *v <= ProtocolVersion::V2)
        .max()
}

pub fn authorized(
    expected: Option<&str>,
    authorization: Option<&str>,
    query: Option<&str>,
) -> bool {
    let Some(expected) = expected.filter(|t| !t.is_empty()) else {
        return false;
    };
    let bearer = authorization.and_then(|h| h.strip_prefix("Bearer "));
    [bearer, query]
        .into_iter()
        .flatten()
        .any(|offered| same(expected.as_bytes(), offered.as_bytes()))
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn frame(kind: FrameType, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + payload.len());
    out.push(u32::from(kind) as u8);
    out.extend_from_slice(payload);
    out
}

pub fn split_frame(msg: &[u8]) -> Option<(FrameType, &[u8])> {
    let first = *msg.first()?;
    let len = 1usize << (first >> 6);
    let head = msg.get(..len)?;
    let tag = head[1..]
        .iter()
        .fold(u64::from(first & 0x3f), |acc, b| acc << 8 | u64::from(*b));
    let kind = FrameType::from_repr(u32::try_from(tag).ok()?)?;
    Some((kind, &msg[len..]))
}

pub fn challenge(challenge: &[u8; 16]) -> Vec<u8> {
    frame(FrameType::ServerChallenge, challenge)
}

pub fn confirms() -> Vec<u8> {
    frame(FrameType::ServerConfirmsAuth, &[])
}

pub fn denies(reason: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(reason.len() + 2);
    let mut n = reason.len();
    while n >= 0x80 {
        payload.push(n as u8 | 0x80);
        n >>= 7;
    }
    payload.push(n as u8);
    payload.extend_from_slice(reason.as_bytes());
    frame(FrameType::ServerDeniesAuth, &payload)
}

pub fn endpoint_gone(key: &Key) -> Vec<u8> {
    frame(FrameType::EndpointGone, key)
}

pub fn same_endpoint_connected() -> Vec<u8> {
    frame(FrameType::Status, &[SAME_ENDPOINT_ID_CONNECTED])
}

pub fn verify_auth(challenge: &[u8; 16], msg: &[u8]) -> Option<Key> {
    let (FrameType::ClientAuth, body) = split_frame(msg)? else {
        return None;
    };
    let (key, rest) = body.split_first_chunk::<KEY_LEN>()?;
    let (&SIGNATURE_LEN, rest) = rest.split_first()? else {
        return None;
    };
    let signature = rest.first_chunk::<64>()?;
    let message = blake3::derive_key(CHALLENGE_CONTEXT, challenge);
    PublicKey::from_bytes(key)
        .ok()?
        .verify(&message, &Signature::from_bytes(signature))
        .ok()?;
    Some(*key)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Forward(Key, Vec<u8>),
    Reply(Vec<u8>),
    Ignore,
}

pub fn from_client(src: &Key, msg: &[u8]) -> Result<Action, &'static str> {
    if msg.len() > MAX_PACKET_SIZE {
        return Err("frame too large");
    }
    let (kind, body) = split_frame(msg).ok_or("unknown frame type")?;
    let (out, min) = match kind {
        FrameType::ClientToRelayDatagram => (FrameType::RelayToClientDatagram, KEY_LEN + 1),
        FrameType::ClientToRelayDatagramBatch => {
            (FrameType::RelayToClientDatagramBatch, KEY_LEN + 3)
        }
        FrameType::Ping if body.len() == 8 => {
            return Ok(Action::Reply(frame(FrameType::Pong, body)));
        }
        FrameType::Pong => return Ok(Action::Ignore),
        _ => return Err("unexpected frame"),
    };
    if body.len() < min {
        return Err("short datagram");
    }
    let (dst, datagrams) = body.split_at(KEY_LEN);
    let mut forward = frame(out, src);
    forward.extend_from_slice(datagrams);
    Ok(Action::Forward(
        dst.try_into().map_err(|_| "short datagram")?,
        forward,
    ))
}

#[cfg(test)]
mod tests {
    use iroh_base::SecretKey;
    use serde::Serialize;

    use super::*;

    #[derive(Serialize)]
    struct ServerChallenge {
        challenge: [u8; 16],
    }

    #[derive(Serialize)]
    struct ClientAuth {
        public_key: PublicKey,
        #[serde(with = "serde_bytes")]
        signature: [u8; 64],
    }

    #[derive(Serialize)]
    struct ServerConfirmsAuth;

    #[derive(Serialize)]
    struct ServerDeniesAuth {
        reason: String,
    }

    fn client_auth(secret: &SecretKey, challenge: &[u8; 16]) -> Vec<u8> {
        let message = blake3::derive_key(CHALLENGE_CONTEXT, challenge);
        let auth = ClientAuth {
            public_key: secret.public(),
            signature: secret.sign(&message).to_bytes(),
        };
        frame(
            FrameType::ClientAuth,
            &postcard::to_allocvec(&auth).unwrap(),
        )
    }

    #[test]
    fn handshake_frames_match_postcard() {
        let c = [3u8; 16];
        let wire = postcard::to_allocvec(&ServerChallenge { challenge: c }).unwrap();
        assert_eq!(challenge(&c), [&[0u8][..], &wire].concat());
        let wire = postcard::to_allocvec(&ServerConfirmsAuth).unwrap();
        assert_eq!(confirms(), [&[2u8][..], &wire].concat());
        for reason in ["signature invalid", &"x".repeat(300)] {
            let wire = postcard::to_allocvec(&ServerDeniesAuth {
                reason: reason.into(),
            })
            .unwrap();
            assert_eq!(denies(reason), [&[3u8][..], &wire].concat());
        }
    }

    #[test]
    fn handshake_verifies_the_signed_challenge() {
        let secret = SecretKey::from_bytes(&[7; 32]);
        let c = [9u8; 16];
        let msg = client_auth(&secret, &c);
        assert_eq!(verify_auth(&c, &msg), Some(*secret.public().as_bytes()));
        assert_eq!(verify_auth(&[8; 16], &msg), None);
        let mut tampered = msg.clone();
        tampered[40] ^= 1;
        assert_eq!(verify_auth(&c, &tampered), None);
        assert_eq!(verify_auth(&c, &msg[..msg.len() - 1]), None);
        let mut wrong_kind = msg;
        wrong_kind[0] = 4;
        assert_eq!(verify_auth(&c, &wrong_kind), None);
    }

    #[test]
    fn frame_types_are_quic_varints() {
        assert_eq!(split_frame(&[9, 1]), Some((FrameType::Ping, &[1u8][..])));
        assert_eq!(
            split_frame(&[0x40, 10, 2]),
            Some((FrameType::Pong, &[2u8][..]))
        );
        assert_eq!(split_frame(&[0x40]), None);
        assert_eq!(split_frame(&[]), None);
        assert_eq!(split_frame(&[63]), None);
    }

    #[test]
    fn datagrams_are_rewritten_to_carry_the_source() {
        let src = [1u8; 32];
        let dst = [2u8; 32];
        let one = [&[4u8][..], &dst, &[2], b"hello"].concat();
        let want = [&[6u8][..], &src, &[2], b"hello"].concat();
        assert_eq!(from_client(&src, &one), Ok(Action::Forward(dst, want)));

        let batch = [&[5u8][..], &dst, &[0, 0, 3], b"abcdef"].concat();
        let want = [&[7u8][..], &src, &[0, 0, 3], b"abcdef"].concat();
        assert_eq!(from_client(&src, &batch), Ok(Action::Forward(dst, want)));

        assert!(from_client(&src, &[&[4u8][..], &dst].concat()).is_err());
        assert!(from_client(&src, &[&[5u8][..], &dst, &[0, 0]].concat()).is_err());
        let huge = [&[4u8][..], &dst, &vec![0; MAX_PACKET_SIZE]].concat();
        assert_eq!(from_client(&src, &huge), Err("frame too large"));
        assert!(from_client(&src, &[1, 0]).is_err());
    }

    #[test]
    fn ping_is_answered_with_pong() {
        let ping = [9, 1, 2, 3, 4, 5, 6, 7, 8];
        let pong = vec![10, 1, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(from_client(&[0; 32], &ping), Ok(Action::Reply(pong)));
        assert!(from_client(&[0; 32], &[9, 1]).is_err());
        assert_eq!(from_client(&[0; 32], &[10; 9]), Ok(Action::Ignore));
    }

    #[test]
    fn server_frames() {
        assert_eq!(endpoint_gone(&[5; 32]), [&[8u8][..], &[5; 32]].concat());
        assert_eq!(same_endpoint_connected(), vec![13, 1]);
    }

    #[test]
    fn picks_v2_and_never_v3() {
        let all = "iroh-relay-v3, iroh-relay-v2, iroh-relay-v1";
        assert_eq!(select_version(all), Some(ProtocolVersion::V2));
        assert_eq!(select_version("iroh-relay-v1"), Some(ProtocolVersion::V1));
        assert_eq!(select_version("iroh-relay-v3"), None);
        assert_eq!(select_version(""), None);
    }

    #[test]
    fn token_must_match_exactly() {
        assert!(authorized(Some("tok"), Some("Bearer tok"), None));
        assert!(authorized(Some("tok"), None, Some("tok")));
        assert!(authorized(Some("tok"), Some("Bearer nope"), Some("tok")));
        assert!(!authorized(Some("tok"), Some("Bearer tok2"), None));
        assert!(!authorized(Some("tok"), Some("tok"), None));
        assert!(!authorized(Some("tok"), None, None));
        assert!(!authorized(None, Some("Bearer tok"), None));
        assert!(!authorized(Some(""), Some("Bearer "), Some("")));
    }
}
