use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Paragraph, Row, Table, TableState};
use ratatui::{DefaultTerminal, Frame};

use crate::cli::{NO_SESSIONS, clock};
use crate::ctl::{self, Request, Response};
use crate::identity;
use crate::session::{LogEntry, Overview, PeerStatus, PeerView, Role, RoomView, label, short};

const TICK: Duration = Duration::from_secs(1);
const STATUS_FOR: Duration = Duration::from_secs(4);
const LOG_CAP: usize = 2000;
const KEYS: &str = "Tab pane  j/k move  a approve  R approve+remember  r reject  K kick  c close room  x stop session  / filter  q/Esc quit";

pub async fn run() -> Result<()> {
    let mut app = App::new(identity::home()?);
    let mut terminal = match ratatui::try_init() {
        Ok(terminal) => terminal,
        Err(err) => {
            ratatui::restore();
            return Err(err.into());
        }
    };
    let result = main_loop(&mut terminal, &mut app).await;
    ratatui::restore();
    result
}

async fn main_loop(terminal: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    let mut next_refresh = Instant::now();
    loop {
        if Instant::now() >= next_refresh {
            app.refresh().await;
            next_refresh = Instant::now() + TICK;
        }
        terminal.draw(|frame| app.draw(frame))?;
        let wait = next_refresh.saturating_duration_since(Instant::now());
        if !tokio::task::block_in_place(|| event::poll(wait))? {
            continue;
        }
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && app.on_key(key).await
        {
            return Ok(());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Sessions,
    Rooms,
    Peers,
    Pending,
}

const PANES: [Pane; 4] = [Pane::Sessions, Pane::Rooms, Pane::Peers, Pane::Pending];

enum Mode {
    Normal,
    Filter,
    Confirm {
        question: String,
        path: PathBuf,
        req: Request,
    },
}

struct Live {
    path: PathBuf,
    ov: Overview,
}

struct LogLine {
    at: u64,
    room: String,
    from: String,
    kind: &'static str,
    body: String,
}

struct App {
    home: PathBuf,
    sessions: Vec<Live>,
    last_seq: HashMap<PathBuf, u64>,
    log: Vec<LogLine>,
    focus: Pane,
    sel: [usize; 4],
    mode: Mode,
    filter: String,
    status: Option<(String, Instant)>,
}

impl App {
    fn new(home: PathBuf) -> Self {
        App {
            home,
            sessions: Vec::new(),
            last_seq: HashMap::new(),
            log: Vec::new(),
            focus: Pane::Sessions,
            sel: [0; 4],
            mode: Mode::Normal,
            filter: String::new(),
            status: None,
        }
    }

    fn flash(&mut self, text: String) {
        self.status = Some((text, Instant::now()));
    }

    async fn refresh(&mut self) {
        let paths = match ctl::list_sessions(&self.home).await {
            Ok(paths) => paths,
            Err(err) => return self.flash(format!("listing sessions failed: {err:#}")),
        };
        self.last_seq.retain(|path, _| paths.contains(path));
        let mut sessions = Vec::new();
        let mut added = false;
        for path in paths {
            let Ok(Response::Overview(ov)) = ctl::call(&path, &Request::Overview).await else {
                continue;
            };
            let since = self.last_seq.get(&path).copied();
            if let Ok(Response::Log(entries)) = ctl::call(&path, &Request::Log { since }).await {
                for entry in entries {
                    if since.is_some_and(|seen| entry.seq <= seen) {
                        continue;
                    }
                    let seen = self.last_seq.entry(path.clone()).or_insert(entry.seq);
                    *seen = (*seen).max(entry.seq);
                    self.log.push(log_line(&entry));
                    added = true;
                }
            }
            sessions.push(Live { path, ov });
        }
        sessions.sort_by_key(|live| live.ov.rooms.is_empty());
        self.sessions = sessions;
        if added {
            self.log.sort_by_key(|line| line.at);
            let excess = self.log.len().saturating_sub(LOG_CAP);
            self.log.drain(..excess);
        }
        let lens = [
            self.sessions.len(),
            self.rooms().len(),
            self.peers().len(),
            self.pending().len(),
        ];
        for (sel, len) in self.sel.iter_mut().zip(lens) {
            *sel = (*sel).min(len.saturating_sub(1));
        }
    }

    fn rooms(&self) -> Vec<(&Live, &RoomView)> {
        self.sessions
            .iter()
            .flat_map(|live| live.ov.rooms.iter().map(move |room| (live, room)))
            .collect()
    }

    fn selected_room(&self) -> Option<(&Live, &RoomView)> {
        self.rooms().get(self.sel[1]).copied()
    }

    fn peers(&self) -> Vec<&PeerView> {
        self.selected_room()
            .map(|(_, room)| room.peers.iter().collect())
            .unwrap_or_default()
    }

    fn pending(&self) -> Vec<(&Live, &RoomView, &PeerView)> {
        self.rooms()
            .into_iter()
            .filter(|(_, room)| room.role == Role::Host)
            .flat_map(|(live, room)| {
                room.peers
                    .iter()
                    .filter(|peer| peer.status == PeerStatus::Pending)
                    .map(move |peer| (live, room, peer))
            })
            .collect()
    }

    fn pane_len(&self, pane: Pane) -> usize {
        match pane {
            Pane::Sessions => self.sessions.len(),
            Pane::Rooms => self.rooms().len(),
            Pane::Peers => self.peers().len(),
            Pane::Pending => self.pending().len(),
        }
    }

    fn pending_target(&self) -> Option<(PathBuf, String, String)> {
        let (live, peer) = match self.focus {
            Pane::Pending => self
                .pending()
                .get(self.sel[3])
                .map(|(live, _, peer)| (*live, *peer))?,
            Pane::Peers => {
                let (live, room) = self.selected_room()?;
                let peer = self.peers().get(self.sel[2]).copied()?;
                if room.role != Role::Host || peer.status != PeerStatus::Pending {
                    return None;
                }
                (live, peer)
            }
            _ => return None,
        };
        Some((
            live.path.clone(),
            peer.peer.transport.clone(),
            label(&peer.peer),
        ))
    }

    fn peer_target(&self) -> Option<(PathBuf, String, String)> {
        if self.focus != Pane::Peers {
            return None;
        }
        let (live, _) = self.selected_room()?;
        let peer = self.peers().get(self.sel[2]).copied()?;
        Some((
            live.path.clone(),
            peer.peer.transport.clone(),
            label(&peer.peer),
        ))
    }

    async fn on_key(&mut self, key: KeyEvent) -> bool {
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Filter => {
                match key.code {
                    KeyCode::Char(c) => self.filter.push(c),
                    KeyCode::Backspace => {
                        self.filter.pop();
                    }
                    KeyCode::Esc => self.filter.clear(),
                    KeyCode::Enter => return false,
                    _ => {}
                }
                if key.code != KeyCode::Esc {
                    self.mode = Mode::Filter;
                }
                false
            }
            Mode::Confirm { path, req, .. } => {
                if matches!(key.code, KeyCode::Char('y' | 'Y')) {
                    self.send(&path, req).await;
                } else {
                    self.flash("cancelled".into());
                }
                false
            }
            Mode::Normal => self.on_normal_key(key).await,
        }
    }

    async fn on_normal_key(&mut self, key: KeyEvent) -> bool {
        let pane = PANES.iter().position(|p| *p == self.focus).unwrap_or(0);
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return true,
            KeyCode::Tab => self.focus = PANES[(pane + 1) % PANES.len()],
            KeyCode::BackTab => self.focus = PANES[(pane + PANES.len() - 1) % PANES.len()],
            KeyCode::Down | KeyCode::Char('j') => {
                let last = self.pane_len(self.focus).saturating_sub(1);
                self.sel[pane] = (self.sel[pane] + 1).min(last);
            }
            KeyCode::Up | KeyCode::Char('k') => self.sel[pane] = self.sel[pane].saturating_sub(1),
            KeyCode::Char('/') => self.mode = Mode::Filter,
            KeyCode::Char(c @ ('a' | 'R')) => match self.pending_target() {
                Some((path, peer, name)) => {
                    let remember = c == 'R';
                    let question = if remember {
                        format!("Approve {name} and trust this identity next time?")
                    } else {
                        format!("Approve {name}?")
                    };
                    self.confirm(question, path, Request::Approve { peer, remember });
                }
                None => self.flash("select a pending peer first".into()),
            },
            KeyCode::Char('r') => match self.pending_target() {
                Some((path, peer, _)) => self.send(&path, Request::Reject { peer }).await,
                None => self.flash("select a pending peer first".into()),
            },
            KeyCode::Char('K') => match self.peer_target() {
                Some((path, peer, name)) => {
                    self.confirm(format!("Kick {name}?"), path, Request::Kick { peer })
                }
                None => self.flash("select a peer in the Peers pane first".into()),
            },
            KeyCode::Char('c') => match self.selected_room() {
                Some((live, room)) => {
                    let question = format!("Close room {}?", room.name);
                    let (path, room) = (live.path.clone(), room.id.clone());
                    self.confirm(question, path, Request::Close { room });
                }
                None => self.flash("no room selected".into()),
            },
            KeyCode::Char('x') => match self.sessions.get(self.sel[0]) {
                Some(live) => {
                    let question = stop_question(&live.ov);
                    let path = live.path.clone();
                    self.confirm(question, path, Request::Stop);
                }
                None => self.flash("no session selected".into()),
            },
            _ => {}
        }
        false
    }

    fn confirm(&mut self, question: String, path: PathBuf, req: Request) {
        self.mode = Mode::Confirm {
            question,
            path,
            req,
        };
    }

    async fn send(&mut self, path: &Path, req: Request) {
        let text = match ctl::call(path, &req).await {
            Ok(Response::Error(err)) => format!("error: {err}"),
            Ok(_) => "done".into(),
            Err(err) => format!("error: {err:#}"),
        };
        self.flash(text);
        self.refresh().await;
    }

    fn draw(&self, frame: &mut Frame) {
        let [header, body, log, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(8),
            Constraint::Percentage(35),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        self.draw_footer(frame, footer);
        if self.sessions.is_empty() {
            let hint = frame
                .area()
                .centered(Constraint::Percentage(100), Constraint::Length(1));
            frame.render_widget(Paragraph::new(NO_SESSIONS).centered(), hint);
            return;
        }
        self.draw_header(frame, header);
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)])
                .areas(body);
        let [sessions, rooms] =
            Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(left);
        let [peers, pending] =
            Layout::vertical([Constraint::Percentage(60), Constraint::Percentage(40)]).areas(right);
        self.draw_sessions(frame, sessions);
        self.draw_rooms(frame, rooms);
        self.draw_peers(frame, peers);
        self.draw_pending(frame, pending);
        self.draw_log(frame, log);
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let rooms = self.rooms();
        let peers = rooms
            .iter()
            .flat_map(|(_, room)| &room.peers)
            .filter(|peer| peer.status == PeerStatus::Active)
            .count();
        let unread: usize = self.sessions.iter().map(|live| live.ov.unread).sum();
        let text = format!(
            " agent-p2p   sessions {}   rooms {}   peers {}   pending {}   unread {}",
            self.sessions.len(),
            rooms.len(),
            peers,
            self.pending().len(),
            unread
        );
        let style = Style::new().add_modifier(Modifier::BOLD);
        frame.render_widget(Paragraph::new(text).style(style), area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let (text, style) = match &self.mode {
            Mode::Confirm { question, .. } => (
                format!(" {question} (y/n)"),
                Style::new().fg(Color::Black).bg(Color::Yellow),
            ),
            Mode::Filter => (
                format!(" filter: {}_  (Enter keep, Esc clear)", self.filter),
                Style::new().fg(Color::Cyan),
            ),
            Mode::Normal => match &self.status {
                Some((text, at)) if at.elapsed() < STATUS_FOR => {
                    (format!(" {text}"), Style::new().fg(Color::Yellow))
                }
                _ => (format!(" {KEYS}"), Style::new().fg(Color::DarkGray)),
            },
        };
        frame.render_widget(Paragraph::new(text).style(style), area);
    }

    fn block(&self, title: String, pane: Pane) -> Block<'static> {
        let block = Block::bordered().title(title);
        if self.focus == pane {
            block.border_style(Style::new().fg(Color::Cyan))
        } else {
            block
        }
    }

    fn render_table(
        &self,
        frame: &mut Frame,
        area: Rect,
        pane: Pane,
        table: Table<'_>,
        len: usize,
    ) {
        let index = PANES.iter().position(|p| *p == pane).unwrap_or(0);
        let highlight = if self.focus == pane {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            Style::new().fg(Color::Cyan)
        };
        let mut state = TableState::new().with_selected((len > 0).then_some(self.sel[index]));
        frame.render_stateful_widget(table.row_highlight_style(highlight), area, &mut state);
    }

    fn draw_sessions(&self, frame: &mut Frame, area: Rect) {
        let rows: Vec<Row> = self
            .sessions
            .iter()
            .map(|live| {
                Row::new([
                    short(&live.ov.session).to_string(),
                    live.ov.pid.to_string(),
                    live.ov.rooms.len().to_string(),
                ])
            })
            .collect();
        let len = rows.len();
        let table = Table::new(
            rows,
            [
                Constraint::Length(12),
                Constraint::Length(8),
                Constraint::Min(5),
            ],
        )
        .header(header(["SESSION", "PID", "ROOMS"]))
        .block(self.block(" Sessions ".into(), Pane::Sessions));
        self.render_table(frame, area, Pane::Sessions, table, len);
    }

    fn draw_rooms(&self, frame: &mut Frame, area: Rect) {
        let rows: Vec<Row> = self
            .rooms()
            .into_iter()
            .map(|(live, room)| {
                let role = if room.joined {
                    room.role.as_str()
                } else {
                    "waiting for approval"
                };
                Row::new([
                    room.name.clone(),
                    role.to_string(),
                    room.peers.len().to_string(),
                    short(&live.ov.session).to_string(),
                ])
            })
            .collect();
        let len = rows.len();
        let table = Table::new(
            rows,
            [
                Constraint::Min(10),
                Constraint::Length(20),
                Constraint::Length(6),
                Constraint::Length(12),
            ],
        )
        .header(header(["ROOM", "ROLE", "PEERS", "SESSION"]))
        .block(self.block(" Rooms ".into(), Pane::Rooms));
        self.render_table(frame, area, Pane::Rooms, table, len);
    }

    fn draw_peers(&self, frame: &mut Frame, area: Rect) {
        let selected = self.selected_room();
        let title = match selected {
            Some((_, room)) => format!(" Peers in {} ", room.name),
            None => " Peers ".into(),
        };
        let mut block = self.block(title, Pane::Peers);
        if selected.is_some_and(|(_, room)| room.role == Role::Member) {
            block = block.title_bottom(" host relays messages and can read them ");
        }
        let peers = self.peers();
        let rows: Vec<Row> = peers
            .iter()
            .map(|peer| {
                let row = Row::new([
                    peer.peer.card.name.clone(),
                    peer.status.as_str().to_string(),
                    peer.conn.as_str().to_string(),
                    peer.latency_ms
                        .map(|ms| format!("{ms} ms"))
                        .unwrap_or_else(|| "-".into()),
                    peer.peer.card.working_on.clone(),
                ]);
                if peer.status == PeerStatus::Pending {
                    row.style(Style::new().fg(Color::Yellow))
                } else {
                    row
                }
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(20),
                Constraint::Length(8),
                Constraint::Length(7),
                Constraint::Length(8),
                Constraint::Min(10),
            ],
        )
        .header(header(["NAME", "STATUS", "CONN", "LATENCY", "WORKING ON"]))
        .block(block);
        self.render_table(frame, area, Pane::Peers, table, peers.len());
    }

    fn draw_pending(&self, frame: &mut Frame, area: Rect) {
        let pending = self.pending();
        let mut block = self.block(
            format!(" Pending approvals ({}) ", pending.len()),
            Pane::Pending,
        );
        if !pending.is_empty() && self.focus != Pane::Pending {
            block = block.border_style(Style::new().fg(Color::Yellow));
        }
        let rows: Vec<Row> = pending
            .iter()
            .map(|(_, room, peer)| {
                Row::new([
                    peer.peer.card.name.clone(),
                    room.name.clone(),
                    peer.peer.card.human.clone(),
                    peer.peer.card.repo.clone(),
                ])
                .style(Style::new().fg(Color::Yellow))
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(20),
                Constraint::Length(14),
                Constraint::Length(14),
                Constraint::Min(10),
            ],
        )
        .header(header(["NAME", "ROOM", "HUMAN", "REPO"]))
        .block(block);
        self.render_table(frame, area, Pane::Pending, table, pending.len());
    }

    fn draw_log(&self, frame: &mut Frame, area: Rect) {
        let needle = self.filter.to_lowercase();
        let lines: Vec<&LogLine> = self
            .log
            .iter()
            .filter(|line| {
                needle.is_empty()
                    || [
                        line.room.as_str(),
                        line.from.as_str(),
                        line.kind,
                        line.body.as_str(),
                    ]
                    .iter()
                    .any(|field| field.to_lowercase().contains(&needle))
            })
            .collect();
        let visible = usize::from(area.height.saturating_sub(3));
        let rows: Vec<Row> = lines[lines.len().saturating_sub(visible)..]
            .iter()
            .map(|line| {
                Row::new([
                    clock(line.at),
                    line.room.clone(),
                    line.from.clone(),
                    line.kind.to_string(),
                    line.body.clone(),
                ])
            })
            .collect();
        let title = if self.filter.is_empty() {
            " Message log (UTC) ".to_string()
        } else {
            format!(" Message log (UTC)  filter: {} ", self.filter)
        };
        let table = Table::new(
            rows,
            [
                Constraint::Length(8),
                Constraint::Length(14),
                Constraint::Length(20),
                Constraint::Length(8),
                Constraint::Min(10),
            ],
        )
        .header(header(["TIME", "ROOM", "FROM", "KIND", "MESSAGE"]))
        .block(Block::bordered().title(title));
        frame.render_widget(table, area);
    }
}

fn stop_question(ov: &Overview) -> String {
    let rooms = if ov.rooms.is_empty() {
        "no rooms".to_string()
    } else {
        let names: Vec<&str> = ov.rooms.iter().map(|room| room.name.as_str()).collect();
        format!("rooms: {}", names.join(", "))
    };
    format!(
        "Stop session {} (pid {}, {rooms})? Every connection drops.",
        short(&ov.session),
        ov.pid
    )
}

fn header<const N: usize>(titles: [&'static str; N]) -> Row<'static> {
    Row::new(titles).style(Style::new().add_modifier(Modifier::BOLD))
}

fn log_line(entry: &LogEntry) -> LogLine {
    let (from, kind, body) = match &entry.msg {
        Some(msg) => (msg.from.clone(), msg.kind.as_str(), msg.body.as_str()),
        None => ("-".into(), "event", entry.text.as_str()),
    };
    LogLine {
        at: entry.at,
        room: entry.room.clone().unwrap_or_else(|| "-".into()),
        from,
        kind,
        body: body.lines().next().unwrap_or("").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_short() {
        assert_eq!(clock(86_400 + 3_723), "01:02:03");
        assert_eq!(short("abcdef0123456789xyz"), "abcdef0123456789");
        assert_eq!(short("abc"), "abc");
    }

    #[test]
    fn stop_question_names_the_rooms() {
        let room = |name: &str| RoomView {
            id: name.into(),
            name: name.into(),
            role: Role::Member,
            joined: true,
            peers: Vec::new(),
        };
        let mut ov = Overview {
            session: "92741a81408b".into(),
            pid: 1957,
            identity: String::new(),
            transport: String::new(),
            rooms: Vec::new(),
            unread: 0,
        };
        assert_eq!(
            stop_question(&ov),
            "Stop session 92741a81408b (pid 1957, no rooms)? Every connection drops."
        );
        ov.rooms = vec![room("juristic"), room("auth")];
        assert_eq!(
            stop_question(&ov),
            "Stop session 92741a81408b (pid 1957, rooms: juristic, auth)? Every connection drops."
        );
    }
}
