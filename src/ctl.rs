use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;

use crate::identity;
use crate::proto::{Card, Msg};
use crate::session::{LogEntry, Overview, Session};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Overview,
    Log {
        since: Option<u64>,
    },
    Approve {
        peer: String,
        remember: bool,
    },
    Reject {
        peer: String,
    },
    Kick {
        peer: String,
    },
    Close {
        room: String,
    },
    Stop,
    Invite {
        room: String,
    },
    Open {
        room: String,
        card: Box<Card>,
        #[serde(default)]
        past_warning: bool,
    },
    Unread {
        max: usize,
        max_bytes: usize,
    },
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

const CALL_TIMEOUT: Duration = Duration::from_secs(2);
const LINK_TIMEOUT: Duration = Duration::from_secs(15);

pub fn run_dir(home: &Path) -> PathBuf {
    home.join("run")
}

pub fn socket_path(home: &Path, session: &str) -> PathBuf {
    run_dir(home).join(format!("{session}.sock"))
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub async fn serve(session: Arc<Session>) -> Result<()> {
    let path = session.socket_path().to_path_buf();
    if let Some(dir) = path.parent() {
        identity::private_dir(dir)?;
    }
    let listener =
        UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))?;
    let _remove = RemoveOnDrop(path.clone());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let stopped = Arc::new(Notify::new());
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let session = session.clone();
                let stopped = stopped.clone();
                tokio::spawn(serve_conn(stream, move |req| {
                    let session = session.clone();
                    let stopped = stopped.clone();
                    async move { handle(&session, req, &stopped).await }
                }));
            }
            _ = stopped.notified() => return Ok(()),
        }
    }
}

async fn handle(session: &Arc<Session>, req: Request, stopped: &Arc<Notify>) -> Response {
    let done = |r: Result<()>| match r {
        Ok(()) => Response::Ok,
        Err(e) => Response::Error(format!("{e:#}")),
    };
    match req {
        Request::Overview => Response::Overview(session.peers()),
        Request::Log { since } => Response::Log(session.log(since)),
        Request::Unread { max, max_bytes } => Response::Unread(session.inbox(max, max_bytes)),
        Request::Invite { room } => match session.invite(&room).await {
            Ok(link) => Response::Link(link),
            Err(e) => Response::Error(format!("{e:#}")),
        },
        Request::Open {
            room,
            card,
            past_warning,
        } => match session.open_room_past(&room, *card, past_warning).await {
            Ok(link) => Response::Link(link),
            Err(e) => Response::Error(format!("{e:#}")),
        },
        Request::Approve { peer, remember } => done(session.approve(&peer, remember).await),
        Request::Reject { peer } => done(session.reject(&peer).await),
        Request::Kick { peer } => done(session.kick(&peer).await),
        Request::Close { room } => done(session.close(&room).await),
        Request::Stop => {
            let (session, stopped) = (session.clone(), stopped.clone());
            tokio::spawn(async move {
                session.stop().await;
                stopped.notify_one();
            });
            Response::Ok
        }
    }
}

pub(crate) async fn serve_conn<F, Fut>(stream: UnixStream, handler: F) -> Result<()>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Response>,
{
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await? {
        let resp = match serde_json::from_str::<Request>(&line) {
            Ok(req) => handler(req).await,
            Err(e) => Response::Error(format!("bad request: {e}")),
        };
        let mut out = serde_json::to_vec(&resp)?;
        out.push(b'\n');
        write.write_all(&out).await?;
    }
    Ok(())
}

pub async fn list_sessions(home: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(run_dir(home)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut live = vec![];
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "sock") {
            continue;
        }
        match UnixStream::connect(&path).await {
            Ok(_) => live.push(path),
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {
                let _ = fs::remove_file(&path);
            }
            Err(_) => {}
        }
    }
    live.sort();
    Ok(live)
}

pub async fn call(path: &Path, req: &Request) -> Result<Response> {
    let limit = match req {
        Request::Open { .. } | Request::Invite { .. } => LINK_TIMEOUT,
        _ => CALL_TIMEOUT,
    };
    tokio::time::timeout(limit, call_inner(path, req))
        .await
        .context("the session did not answer in time")?
}

async fn call_inner(path: &Path, req: &Request) -> Result<Response> {
    let stream = UnixStream::connect(path)
        .await
        .with_context(|| format!("connecting to {}", path.display()))?;
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    write.write_all(&line).await?;
    let reply = BufReader::new(read)
        .lines()
        .next_line()
        .await?
        .context("the session closed the connection")?;
    serde_json::from_str(&reply).context("bad response from the session")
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

    #[tokio::test]
    async fn call_round_trip_and_stale_sockets() {
        let home = std::env::temp_dir().join(&crate::proto::random_token()[..12]);
        identity::private_dir(&run_dir(&home)).unwrap();
        let stale = socket_path(&home, "stale");
        drop(UnixListener::bind(&stale).unwrap());
        let live = socket_path(&home, "live");
        let listener = UnixListener::bind(&live).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve_conn(stream, |req| async move {
                    match req {
                        Request::Invite { room } => Response::Link(room),
                        _ => Response::Ok,
                    }
                }));
            }
        });

        let mut found = list_sessions(&home).await.unwrap();
        // A child spawned by a parallel test can hold the dropped listener until it execs.
        for _ in 0..50 {
            if !stale.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            found = list_sessions(&home).await.unwrap();
        }
        assert_eq!(found, vec![live.clone()]);
        assert!(!stale.exists());
        let reply = call(&live, &Request::Invite { room: "r1".into() })
            .await
            .unwrap();
        assert!(matches!(reply, Response::Link(link) if link == "r1"));
        assert!(matches!(
            call(&live, &Request::Stop).await.unwrap(),
            Response::Ok
        ));
        fs::remove_dir_all(home).unwrap();
    }
}
