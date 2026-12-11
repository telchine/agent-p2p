use std::path::PathBuf;
use std::time::Duration;

use agent_p2p::proto::{ALPN, Card, MsgKind, Ticket, random_token};
use agent_p2p::session::{ConnType, JoinState, Relay, Session, relay_mode};
use iroh::endpoint::presets;
use iroh::{Endpoint, RelayUrl};

const RELAY: &str = "http://127.0.0.1:8787";
const TOKEN: &str = "x";

async fn relay_only(relay: &Relay, token: Option<&str>) -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(relay_mode(relay, token).unwrap())
        .clear_ip_transports()
        .bind()
        .await
        .unwrap()
}

fn home(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("agent-p2p-cf-{name}-{}", &random_token()[..12]))
}

fn card(name: &str) -> Card {
    Card {
        name: name.into(),
        ..Card::default()
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn conn_to(s: &Session, name: &str) -> Option<ConnType> {
    s.peers()
        .rooms
        .iter()
        .flat_map(|r| &r.peers)
        .find(|p| p.peer.card.name == name)
        .map(|p| p.conn)
}

#[tokio::test]
#[ignore = "needs `npx wrangler dev --port 8787` in relay-worker/ with RELAY_TOKEN=x"]
async fn room_over_the_cloudflare_relay() {
    let url: RelayUrl = RELAY.parse().unwrap();
    let host_endpoint = relay_only(&Relay::Custom(url.clone()), Some(TOKEN)).await;
    tokio::time::timeout(Duration::from_secs(10), host_endpoint.online())
        .await
        .expect("the host reaches the relay");
    let host = Session::start_with(home("host"), host_endpoint).unwrap();
    let member = Session::start_with(home("member"), relay_only(&Relay::None, None).await).unwrap();

    let link = host.open_room("cf", card("host")).await.unwrap();
    let mut ticket = Ticket::from_link(&link).unwrap();
    assert_eq!(ticket.host.ip_addrs().count(), 0);
    assert_eq!(ticket.host.relay_urls().next(), Some(&url));
    ticket.relay = Some(url);
    ticket.relay_token = Some(TOKEN.into());

    let state = member
        .join(&ticket.to_link().unwrap(), card("member"))
        .await
        .unwrap();
    assert_eq!(state, JoinState::Pending);
    host.approve("member", false).await.unwrap();
    until("welcome", || member.peers().rooms.iter().any(|r| r.joined)).await;

    member
        .send(
            "host",
            None,
            MsgKind::Question,
            "over cloudflare?".into(),
            vec![],
            None,
        )
        .await
        .unwrap();
    until("the question", || {
        host.log(None)
            .iter()
            .any(|e| e.msg.as_ref().is_some_and(|m| m.body == "over cloudflare?"))
    })
    .await;

    assert_eq!(conn_to(&host, "member"), Some(ConnType::Relay));
    assert_eq!(conn_to(&member, "host"), Some(ConnType::Relay));
}
