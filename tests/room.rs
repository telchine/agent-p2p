use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use agent_p2p::identity;
use agent_p2p::proto::{
    ALPN, Card, Frame, Link, Msg, MsgKind, Peer, Ticket, now_secs, random_token, read_frame,
    write_frame,
};
use agent_p2p::session::{
    INBOUND_LIMIT, JoinState, KEEP_IDLE, KEPT_WARN, PeerStatus, RATE_LIMIT, Role, Session,
};
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, SecretKey, TransportAddr};

async fn endpoint() -> Endpoint {
    Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .bind_addr((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .bind()
        .await
        .unwrap()
}

async fn node() -> (Arc<Session>, PathBuf) {
    let home = std::env::temp_dir().join(format!("agent-p2p-room-{}", &random_token()[..12]));
    let session = Session::start_with(home.clone(), endpoint().await).unwrap();
    (session, home)
}

async fn keeper_node() -> (Arc<Session>, PathBuf) {
    let home = std::env::temp_dir().join(format!("agent-p2p-keep-{}", &random_token()[..12]));
    let session = Session::keeper_with(home.clone(), endpoint().await).unwrap();
    (session, home)
}

fn card(name: &str) -> Card {
    Card {
        name: name.into(),
        ..Card::default()
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn status_of(s: &Session, name: &str) -> Option<PeerStatus> {
    s.peers()
        .rooms
        .iter()
        .flat_map(|r| &r.peers)
        .find(|p| p.peer.card.name == name)
        .map(|p| p.status)
}

fn delivered(s: &Session) -> Vec<Msg> {
    s.log(None)
        .into_iter()
        .filter(|e| e.text.contains(" -> you: "))
        .filter_map(|e| e.msg)
        .collect()
}

fn unread(s: &Session, body: &str) -> Option<Msg> {
    delivered(s).into_iter().find(|m| m.body == body)
}

fn logged(s: &Session, text: &str) -> bool {
    s.log(None).iter().any(|e| e.text.contains(text))
}

async fn say(s: &Session, to: &str, kind: MsgKind, body: &str) -> anyhow::Result<String> {
    s.send(to, None, kind, body.into(), vec![], None).await
}

fn forged(body: &str, url: &str) -> Frame {
    Frame::Msg(Msg {
        id: "f1".into(),
        room: "elsewhere".into(),
        from: "host (0000000000)".into(),
        to: None,
        kind: MsgKind::HeadsUp,
        body: body.into(),
        links: vec![Link {
            url: url.into(),
            title: None,
        }],
        reply_to: None,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_lifecycle() {
    let (host, host_home) = node().await;
    let (alice, alice_home) = node().await;
    let (bob, bob_home) = node().await;

    let link = host.open_room("demo", card("host")).await.unwrap();
    assert_eq!(
        alice.join(&link, card("alice")).await.unwrap(),
        JoinState::Pending
    );
    until("alice pending on host", || {
        status_of(&host, "alice") == Some(PeerStatus::Pending)
    })
    .await;
    assert_eq!(status_of(&alice, "host"), Some(PeerStatus::Pending));
    assert!(logged(&host, "wants to join"));

    assert!(matches!(
        bob.join(&link, card("bob")).await.unwrap(),
        JoinState::Rejected { .. }
    ));
    assert!(bob.peers().rooms.is_empty());

    host.approve("alice", true).await.unwrap();
    until("alice admitted", || {
        status_of(&alice, "host") == Some(PeerStatus::Active)
    })
    .await;
    let view = alice.peers();
    assert_eq!(view.rooms[0].name, "demo");
    assert_eq!(view.rooms[0].role, Role::Member);

    let link = host.invite("demo").await.unwrap();
    assert_eq!(
        bob.join(&link, card("bob")).await.unwrap(),
        JoinState::Pending
    );
    until("bob pending on host", || {
        status_of(&host, "bob") == Some(PeerStatus::Pending)
    })
    .await;
    host.approve("bob", false).await.unwrap();
    until("bob admitted", || {
        status_of(&bob, "alice") == Some(PeerStatus::Active)
    })
    .await;
    until("alice sees bob", || {
        status_of(&alice, "bob") == Some(PeerStatus::Active)
    })
    .await;

    say(&alice, "bob", MsgKind::Question, "q1").await.unwrap();
    until("bob gets q1", || unread(&bob, "q1").is_some()).await;
    let q1 = unread(&bob, "q1").unwrap();
    assert!(q1.from.starts_with("alice ("), "from was {}", q1.from);
    assert_eq!(q1.room, "demo");
    assert_eq!(q1.to.as_deref(), Some(bob.peers().transport.as_str()));
    assert!(unread(&host, "q1").is_none());

    bob.send(
        "host",
        None,
        MsgKind::Answer,
        "a1".into(),
        vec![],
        Some(q1.id),
    )
    .await
    .unwrap();
    until("host gets a1", || unread(&host, "a1").is_some()).await;
    assert!(unread(&host, "a1").unwrap().from.starts_with("bob ("));
    assert!(
        say(&bob, "host", MsgKind::Answer, "no reply_to")
            .await
            .is_err()
    );

    say(&bob, "all", MsgKind::HeadsUp, "hi all").await.unwrap();
    until("alice gets the broadcast", || {
        unread(&alice, "hi all").is_some()
    })
    .await;
    until("host gets the broadcast", || {
        unread(&host, "hi all").is_some()
    })
    .await;
    assert!(unread(&bob, "hi all").is_none());
    assert!(!bob.inbox(usize::MAX, usize::MAX).is_empty());
    assert!(bob.inbox(usize::MAX, usize::MAX).is_empty());
    assert!(say(&bob, "all", MsgKind::Question, "q all").await.is_err());

    let ticket = Ticket::from_link(&host.invite("demo").await.unwrap()).unwrap();
    let raw = endpoint().await;
    let conn = raw.connect(ticket.host.clone(), ALPN).await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let key = SecretKey::generate();
    let mallory = card("mallory");
    let signature = identity::sign_binding(&key, &mallory, &raw.id().to_string()).unwrap();
    let hello = Frame::Hello {
        invite_secret: ticket.secret,
        card: mallory,
        identity: key.public().to_string(),
        signature,
    };
    write_frame(&mut send, &hello).await.unwrap();
    assert_eq!(read_frame(&mut recv).await.unwrap(), Some(Frame::Pending));
    host.approve("mallory", false).await.unwrap();
    match read_frame(&mut recv).await.unwrap() {
        Some(Frame::Welcome {
            room_name, members, ..
        }) => {
            assert_eq!(room_name, "demo");
            assert_eq!(members.len(), 3);
        }
        other => panic!("expected a welcome, got {other:?}"),
    }
    write_frame(&mut send, &forged("bad link", "file:///etc/passwd"))
        .await
        .unwrap();
    write_frame(&mut send, &forged("forged", "https://example.com"))
        .await
        .unwrap();
    until("alice gets the forged message", || {
        unread(&alice, "forged").is_some()
    })
    .await;
    let m = unread(&alice, "forged").unwrap();
    assert!(m.from.starts_with("mallory ("), "from was {}", m.from);
    assert_eq!(m.room, "demo");
    assert!(unread(&alice, "bad link").is_none());
    assert!(unread(&host, "forged").is_some());
    assert!(logged(&host, "dropped a message from mallory"));

    let mut sent = 1;
    loop {
        match say(&alice, "bob", MsgKind::HeadsUp, &format!("n{sent}")).await {
            Ok(_) => sent += 1,
            Err(e) => {
                assert!(e.to_string().contains("ask your human"), "{e}");
                break;
            }
        }
        assert!(sent <= RATE_LIMIT);
    }
    assert_eq!(sent, RATE_LIMIT);
    let last = format!("n{}", RATE_LIMIT - 1);
    until("bob gets the last allowed message", || {
        unread(&bob, &last).is_some()
    })
    .await;

    alice.leave("demo").await.unwrap();
    assert!(alice.peers().rooms.is_empty());
    until("host sees alice leave", || {
        status_of(&host, "alice").is_none()
    })
    .await;
    until("bob sees alice leave", || {
        status_of(&bob, "alice").is_none()
    })
    .await;
    let link = host.invite("demo").await.unwrap();
    match alice.join(&link, card("alice")).await.unwrap() {
        JoinState::Joined { room_name, members } => {
            assert_eq!(room_name, "demo");
            assert!(members.iter().any(|p| p.card.name == "bob"));
        }
        other => panic!("remembered peer was not admitted: {other:?}"),
    }
    assert!(logged(&host, "joined (remembered)"));
    until("bob sees alice again", || {
        status_of(&bob, "alice") == Some(PeerStatus::Active)
    })
    .await;

    host.kick("bob").await.unwrap();
    until("bob is out", || bob.peers().rooms.is_empty()).await;
    assert!(logged(&bob, "removed by the host"));
    until("alice sees bob go", || status_of(&alice, "bob").is_none()).await;

    host.close("demo").await.unwrap();
    assert!(host.peers().rooms.is_empty());
    until("alice's room ends", || alice.peers().rooms.is_empty()).await;
    assert!(logged(&alice, "closed the room"));
    let mut saw_bye = false;
    while let Ok(Ok(Some(frame))) =
        tokio::time::timeout(Duration::from_secs(5), read_frame(&mut recv)).await
    {
        if frame == Frame::Bye {
            saw_bye = true;
            break;
        }
    }
    assert!(saw_bye);
    conn.close(0u32.into(), b"bye");

    let seq = host.log(None).last().unwrap().seq;
    assert!(host.log(Some(seq)).is_empty());
    assert_eq!(host.log(Some(seq - 1)).len(), 1);

    for s in [&host, &alice, &bob] {
        s.stop().await;
    }
    raw.close().await;
    for home in [host_home, alice_home, bob_home] {
        let _ = std::fs::remove_dir_all(home);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn joiner_drops_early_and_flooding_messages() {
    let (alice, home) = node().await;
    let fake = endpoint().await;
    let addr = EndpointAddr::from_parts(
        fake.id(),
        fake.bound_sockets().into_iter().map(TransportAddr::Ip),
    );
    let link = Ticket {
        host: addr,
        room: random_token(),
        secret: random_token(),
        expires: now_secs() + 60,
        relay: None,
        relay_token: None,
    }
    .to_link()
    .unwrap();
    let server = tokio::spawn(async move {
        let conn = fake.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let hello = read_frame(&mut recv).await.unwrap();
        assert!(matches!(hello, Some(Frame::Hello { .. })));
        let welcome = Frame::Welcome {
            room_name: "fake".into(),
            members: vec![],
            pass: None,
        };
        let mut frames = vec![Frame::Pending, forged("early", "https://e.x"), welcome];
        frames.extend((0..=INBOUND_LIMIT).map(|i| forged(&format!("f{i}"), "https://e.x")));
        frames.push(Frame::Joined {
            peer: Peer {
                identity: String::new(),
                transport: "marker".into(),
                card: card("marker"),
            },
        });
        for frame in &frames {
            write_frame(&mut send, frame).await.unwrap();
        }
        conn.closed().await;
        fake.close().await;
    });
    assert_eq!(
        alice.join(&link, card("alice")).await.unwrap(),
        JoinState::Pending
    );
    until("the flood is read", || {
        status_of(&alice, "marker").is_some()
    })
    .await;
    let got = delivered(&alice);
    assert_eq!(got.len(), INBOUND_LIMIT);
    assert!(got.iter().all(|m| m.body != "early"));
    assert_eq!(got[0].body, "f0");
    let floods = alice
        .log(None)
        .iter()
        .filter(|e| e.text.contains("too many messages"))
        .count();
    assert_eq!(floods, 1);
    alice.stop().await;
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kept_room_comes_back_without_link_or_approval() {
    let (keeper, keeper_home) = keeper_node().await;
    let owner = Session::start_with(keeper_home.clone(), endpoint().await).unwrap();
    let link = keeper.open_room("kept", card("room keeper")).await.unwrap();
    assert!(keeper.peers().rooms[0].kept);
    let state = owner.join(&link, card("owner")).await.unwrap();
    assert!(matches!(state, JoinState::Joined { .. }), "{state:?}");

    let (plain, plain_home) = node().await;
    let twin = Session::start_with(plain_home, endpoint().await).unwrap();
    let link = plain.open_room("plain", card("plain")).await.unwrap();
    assert_eq!(
        twin.join(&link, card("twin")).await.unwrap(),
        JoinState::Pending
    );

    let (alice, alice_home) = node().await;
    let link = keeper.invite("kept").await.unwrap();
    assert_eq!(
        alice.join(&link, card("alice")).await.unwrap(),
        JoinState::Pending
    );
    until("alice pending", || {
        status_of(&keeper, "alice") == Some(PeerStatus::Pending)
    })
    .await;
    keeper.approve("alice", false).await.unwrap();
    until("alice saved the room", || alice.saved_rooms().len() == 1).await;
    let first_pass = alice.saved_rooms()[0].ticket.clone();
    alice.stop().await;
    until("alice gone from the keeper", || {
        status_of(&keeper, "alice").is_none()
    })
    .await;

    let alice = Session::start_with(alice_home.clone(), endpoint().await).unwrap();
    let state = alice.rejoin("kept", card("alice")).await.unwrap();
    assert!(matches!(state, JoinState::Joined { .. }), "{state:?}");
    let second_pass = alice.saved_rooms()[0].ticket.clone();
    assert_ne!(first_pass.secret, second_pass.secret);

    keeper.kick("alice").await.unwrap();
    until("alice removed", || alice.peers().rooms.is_empty()).await;
    assert!(alice.saved_rooms().is_empty());
    let again = Session::start_with(alice_home, endpoint().await).unwrap();
    for pass in [first_pass, second_pass] {
        let state = again.join(&pass.to_link().unwrap(), card("alice")).await;
        assert!(matches!(state, Ok(JoinState::Rejected { .. })), "{state:?}");
    }
    for s in [keeper, owner, plain, twin, alice, again] {
        s.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kept_rooms_are_reused_warned_and_expire() {
    let (keeper, _) = keeper_node().await;
    let first = keeper.open_room("a", card("k")).await.unwrap();
    let again = keeper.open_room("a", card("k")).await.unwrap();
    let room = |link: &str| Ticket::from_link(link).unwrap().room;
    assert_eq!(room(&first), room(&again));
    for n in 1..KEPT_WARN {
        keeper.open_room(&format!("r{n}"), card("k")).await.unwrap();
    }
    let err = keeper.open_room("one-more", card("k")).await.unwrap_err();
    assert!(err.to_string().contains("past_warning"), "{err}");
    keeper
        .open_room_past("one-more", card("k"), true)
        .await
        .unwrap();

    let now = now_secs();
    assert!(!keeper.sweep_idle(now));
    assert!(keeper.sweep_idle(now + KEEP_IDLE.as_secs()));
    assert!(keeper.peers().rooms.is_empty());
    keeper.stop().await;
}
