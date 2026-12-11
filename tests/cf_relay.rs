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

fn drop_home(dir: &PathBuf) {
    if dir.starts_with(std::env::temp_dir()) {
        std::fs::remove_dir_all(dir).unwrap();
    }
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
    let relay = Relay::Custom(url.clone());

    let wrong = relay_only(&relay, Some("wrong")).await;
    tokio::time::timeout(Duration::from_secs(3), wrong.online())
        .await
        .expect_err("a wrong token is refused");
    wrong.close().await;

    let host_home = home("host");
    let member_home = home("member");
    unsafe { std::env::set_var("AGENT_P2P_HOME", &host_home) };
    let host = Session::start(relay, Some(TOKEN.into())).await.unwrap();
    let member =
        Session::start_with(member_home.clone(), relay_only(&Relay::None, None).await).unwrap();

    let link = host.open_room("cf", card("host")).await.unwrap();
    let ticket = Ticket::from_link(&link).unwrap();
    assert_eq!(
        ticket.host.relay_urls().next(),
        Some(&url),
        "the host reaches the relay"
    );
    assert_eq!(ticket.relay.as_ref(), Some(&url));
    assert_eq!(ticket.relay_token.as_deref(), Some(TOKEN));

    let state = member.join(&link, card("member")).await.unwrap();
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

    host.stop().await;
    member.stop().await;
    drop_home(&host_home);
    drop_home(&member_home);
}
