use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::cli::NO_SESSIONS;
use crate::ctl::{self, Request, Response};
use crate::identity;
use crate::session::{LogEntry, Overview, PeerStatus, PeerView, Role, RoomView, label, short};

const TICK: Duration = Duration::from_secs(1);
const STATUS_FOR: Duration = Duration::from_secs(4);
const LOG_CAP: usize = 2000;

type Hint = (&'static str, &'static str);

const DASH_KEYS: &[Hint] = &[
    ("Tab", "pane"),
    ("j/k", "move"),
    ("Enter", "zoom"),
    ("l", "log"),
    ("a", "approve"),
    ("R", "approve+remember"),
    ("r", "reject"),
    ("K", "kick"),
    ("c", "close room"),
    ("x", "stop session"),
    ("/", "filter"),
    ("?", "help"),
    ("q", "quit"),
];
const DASH_SHORT: &[Hint] = &[
    ("Tab", "pane"),
    ("j/k", "move"),
    ("Enter", "zoom"),
    ("?", "help"),
    ("q", "quit"),
];
const ZOOM_KEYS: &[Hint] = &[
    ("Tab", "next pane"),
    ("j/k", "move"),
    ("a", "approve"),
    ("R", "approve+remember"),
    ("r", "reject"),
    ("K", "kick"),
    ("c", "close room"),
    ("x", "stop session"),
    ("?", "help"),
    ("q", "back"),
];
const ZOOM_SHORT: &[Hint] = &[("j/k", "move"), ("?", "help"), ("q", "back")];
const LOG_KEYS: &[Hint] = &[
    ("j/k", "scroll"),
    ("PgUp/PgDn", "page"),
    ("g/G", "top/bottom"),
    ("/", "filter"),
    ("e", "events"),
    ("?", "help"),
    ("q", "back"),
];
const LOG_SHORT: &[Hint] = &[
    ("j/k", "scroll"),
    ("G", "bottom"),
    ("?", "help"),
    ("q", "back"),
];
const HELP_KEYS: &[Hint] = &[("j/k", "scroll"), ("q", "close")];

const HELP: &[(&str, &[Hint])] = &[
    (
        "Dashboard",
        &[
            ("Tab Shift-Tab", "next / previous pane"),
            ("j k Up Down", "move in the pane"),
            ("Enter z", "full screen for the pane"),
            ("l", "open the message log"),
            ("a", "approve the pending peer"),
            ("R", "approve and remember"),
            ("r", "reject"),
            ("K", "kick the peer"),
            ("c", "close the room"),
            ("x", "stop the session"),
            ("/", "filter the log"),
            ("e", "show or hide events"),
            ("q Esc", "quit"),
        ],
    ),
    (
        "Full-screen pane",
        &[
            ("Tab Shift-Tab", "next / previous pane"),
            ("a R r K c x", "act as on the dashboard"),
            ("q Esc", "back to the dashboard"),
        ],
    ),
    (
        "Message log",
        &[
            ("j k Up Down", "scroll a line"),
            ("PgUp PgDn Space", "scroll a page"),
            ("g Home", "top"),
            ("G End", "bottom, follow new messages"),
            ("/", "filter"),
            ("e", "show or hide events"),
            ("q Esc", "back to the dashboard"),
        ],
    ),
    (
        "Everywhere",
        &[
            ("?", "this help (q, Esc or ? closes)"),
            ("y", "confirm when asked"),
        ],
    ),
];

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
    Log,
}

const PANES: [Pane; 5] = [
    Pane::Sessions,
    Pane::Rooms,
    Pane::Peers,
    Pane::Pending,
    Pane::Log,
];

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
    time: String,
    room: String,
    from: String,
    to: Option<String>,
    kind: &'static str,
    body: String,
    links: Vec<String>,
}

struct App {
    home: PathBuf,
    sessions: Vec<Live>,
    last_seq: HashMap<PathBuf, u64>,
    log: Vec<LogLine>,
    focus: Pane,
    sel: [usize; 5],
    mode: Mode,
    filter: String,
    status: Option<(String, Instant)>,
    zoom: Option<Pane>,
    offsets: [Cell<usize>; 5],
    help: bool,
    hide_events: bool,
    log_top: Option<usize>,
    unseen: bool,
    log_geom: Cell<(usize, usize)>,
    help_top: u16,
    help_max: Cell<u16>,
}

impl App {
    fn new(home: PathBuf) -> Self {
        App {
            home,
            sessions: Vec::new(),
            last_seq: HashMap::new(),
            log: Vec::new(),
            focus: Pane::Sessions,
            sel: [0; 5],
            mode: Mode::Normal,
            filter: String::new(),
            status: None,
            zoom: None,
            offsets: Default::default(),
            help: false,
            hide_events: false,
            log_top: None,
            unseen: false,
            log_geom: Cell::new((0, 0)),
            help_top: 0,
            help_max: Cell::new(0),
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
        let mut added = Vec::new();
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
                    added.push(entry);
                }
            }
            sessions.push(Live { path, ov });
        }
        sessions.sort_by_key(|live| live.ov.rooms.is_empty());
        self.sessions = sessions;
        self.add_log(&added);
        let lens = PANES.map(|pane| self.pane_len(pane));
        for (sel, len) in self.sel.iter_mut().zip(lens) {
            *sel = (*sel).min(len.saturating_sub(1));
        }
    }

    fn add_log(&mut self, entries: &[LogEntry]) {
        if entries.is_empty() {
            return;
        }
        self.log.extend(entries.iter().map(log_line));
        self.log.sort_by_key(|line| line.at);
        let excess = self.log.len().saturating_sub(LOG_CAP);
        self.log.drain(..excess);
        if self.log_top.is_some() {
            self.unseen = true;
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
            Pane::Log => 0,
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
            Mode::Normal if self.help => {
                self.on_help_key(key);
                false
            }
            Mode::Normal => match key.code {
                KeyCode::Char('?') => {
                    self.help = true;
                    self.help_top = 0;
                    false
                }
                KeyCode::Char('/') => {
                    self.mode = Mode::Filter;
                    false
                }
                KeyCode::Char('e') => {
                    self.hide_events = !self.hide_events;
                    false
                }
                _ if self.zoom == Some(Pane::Log) => {
                    self.on_log_key(key);
                    false
                }
                _ => self.on_dashboard_key(key).await,
            },
        }
    }

    fn on_help_key(&mut self, key: KeyEvent) {
        let max = self.help_max.get();
        match key.code {
            KeyCode::Char('q' | '?') | KeyCode::Esc => self.help = false,
            KeyCode::Down | KeyCode::Char('j') => self.help_top = (self.help_top + 1).min(max),
            KeyCode::Up | KeyCode::Char('k') => self.help_top = self.help_top.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => self.help_top = max,
            KeyCode::PageUp => self.help_top = 0,
            _ => {}
        }
    }

    fn on_log_key(&mut self, key: KeyEvent) {
        let (total, height) = self.log_geom.get();
        let max = total.saturating_sub(height);
        let top = self.log_top.unwrap_or(max).min(max);
        let page = height.saturating_sub(1).max(1);
        let top = match key.code {
            KeyCode::Char('q') | KeyCode::Esc => {
                self.zoom = None;
                return;
            }
            KeyCode::Down | KeyCode::Char('j') => top + 1,
            KeyCode::Up | KeyCode::Char('k') => top.saturating_sub(1),
            KeyCode::PageDown | KeyCode::Char(' ') => top + page,
            KeyCode::PageUp => top.saturating_sub(page),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => max,
            _ => return,
        };
        self.log_top = (top < max).then_some(top);
        if self.log_top.is_none() {
            self.unseen = false;
        }
    }

    fn zoom_to(&mut self, pane: Pane) {
        self.zoom = Some(pane);
        if pane == Pane::Log {
            self.log_top = None;
            self.unseen = false;
        }
    }

    async fn on_dashboard_key(&mut self, key: KeyEvent) -> bool {
        let pane = PANES.iter().position(|p| *p == self.focus).unwrap_or(0);
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc if self.zoom.is_some() => self.zoom = None,
            KeyCode::Char('q') | KeyCode::Esc => return true,
            KeyCode::Tab | KeyCode::BackTab => {
                let step = if key.code == KeyCode::Tab {
                    1
                } else {
                    PANES.len() - 1
                };
                self.focus = PANES[(pane + step) % PANES.len()];
                if self.zoom.is_some() {
                    self.zoom_to(self.focus);
                }
            }
            KeyCode::Char('l') => self.zoom_to(Pane::Log),
            KeyCode::Enter | KeyCode::Char('z') => self.zoom_to(self.focus),
            KeyCode::Down | KeyCode::Char('j') => {
                let last = self.pane_len(self.focus).saturating_sub(1);
                self.sel[pane] = (self.sel[pane] + 1).min(last);
            }
            KeyCode::Up | KeyCode::Char('k') => self.sel[pane] = self.sel[pane].saturating_sub(1),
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
        let area = frame.area();
        let footer = self.footer(area.width);
        let height = (footer.line_count(area.width) as u16).min(area.height);
        let [main, bottom] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(height)]).areas(area);
        frame.render_widget(footer, bottom);
        match self.zoom {
            None => self.draw_dashboard(frame, main),
            Some(Pane::Log) => self.draw_log_view(frame, main),
            Some(Pane::Sessions) => self.draw_sessions(frame, main),
            Some(Pane::Rooms) => self.draw_rooms(frame, main),
            Some(Pane::Peers) => self.draw_peers(frame, main),
            Some(Pane::Pending) => self.draw_pending(frame, main),
        }
        if self.help {
            self.draw_help(frame, main);
        }
        scrub(frame.buffer_mut());
    }

    fn footer(&self, width: u16) -> Paragraph<'static> {
        let text = match &self.mode {
            Mode::Confirm { question, .. } => Some((
                format!(" {question} (y/n)"),
                Style::new().fg(Color::Black).bg(Color::Yellow),
            )),
            Mode::Filter => Some((
                format!(" filter: {}_  (Enter keep, Esc clear)", self.filter),
                Style::new().fg(Color::Cyan),
            )),
            Mode::Normal => self
                .status
                .as_ref()
                .filter(|(_, at)| at.elapsed() < STATUS_FOR)
                .map(|(text, _)| (format!(" {text}"), Style::new().fg(Color::Yellow))),
        };
        if let Some((text, style)) = text {
            return Paragraph::new(text).style(style).wrap(Wrap { trim: false });
        }
        let (full, compact) = match (self.help, self.zoom) {
            (true, _) => (HELP_KEYS, HELP_KEYS),
            (_, Some(Pane::Log)) => (LOG_KEYS, LOG_SHORT),
            (_, Some(_)) => (ZOOM_KEYS, ZOOM_SHORT),
            (_, None) => (DASH_KEYS, DASH_SHORT),
        };
        let mut lines = pack(full, width);
        if lines.len() > 2 {
            lines = pack(compact, width);
        }
        Paragraph::new(lines)
    }

    fn draw_dashboard(&self, frame: &mut Frame, area: Rect) {
        if self.sessions.is_empty() {
            let hint = area.centered(Constraint::Percentage(100), Constraint::Length(1));
            frame.render_widget(Paragraph::new(NO_SESSIONS).centered(), hint);
            return;
        }
        let rows = |n: usize| n.min(usize::from(u16::MAX)) as u16 + 3;
        let sessions_h = rows(self.sessions.len());
        let rooms_h = rows(self.rooms().len());
        let peers_h = rows(self.peers().len());
        let pending = self.pending().len();
        let pending_h = if pending == 0 { 1 } else { rows(pending) };
        let need = (sessions_h + rooms_h).max(peers_h + pending_h);
        let rest = area.height.saturating_sub(1);
        let top_h = need.min((rest / 3).max((rest / 2).min(8)));
        let [header, top, log] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(top_h),
            Constraint::Fill(1),
        ])
        .areas(area);
        self.draw_header(frame, header);
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(35), Constraint::Percentage(65)]).areas(top);
        let [sessions, rooms] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(rooms_h.min(top_h / 2)),
        ])
        .areas(left);
        let [peers, pending_area] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(pending_h.min(top_h / 2)),
        ])
        .areas(right);
        self.draw_sessions(frame, sessions);
        self.draw_rooms(frame, rooms);
        self.draw_peers(frame, peers);
        self.draw_pending(frame, pending_area);
        let mut block = Block::bordered().title(self.log_title());
        if self.focus == Pane::Log {
            block = block.border_style(Style::new().fg(Color::Cyan));
        }
        frame.render_widget(&block, log);
        self.render_log(frame, block.inner(log), None);
    }

    fn log_title(&self) -> String {
        let mut title = " Message log ".to_string();
        if !self.filter.is_empty() {
            title.push_str(&format!(" filter: {} ", self.filter));
        }
        if self.hide_events {
            title.push_str(" events hidden ");
        }
        title
    }

    fn draw_log_view(&self, frame: &mut Frame, area: Rect) {
        let mut block = Block::bordered().title(self.log_title());
        if self.log_top.is_some() {
            let hint = if self.unseen {
                " new messages below, G to follow "
            } else {
                " more below, G to follow "
            };
            block = block.title_bottom(Line::from(hint).right_aligned().fg(Color::Yellow));
        }
        frame.render_widget(&block, area);
        let inner = block.inner(area);
        let total = self.render_log(frame, inner, self.log_top);
        self.log_geom.set((total, usize::from(inner.height)));
    }

    fn visible_log(&self) -> Vec<&LogLine> {
        let needle = self.filter.to_lowercase();
        self.log
            .iter()
            .filter(|line| !(self.hide_events && line.kind == "event"))
            .filter(|line| {
                needle.is_empty()
                    || [&line.room, &line.from, line.kind, &line.body]
                        .into_iter()
                        .chain(line.links.iter().map(String::as_str))
                        .any(|field| field.to_lowercase().contains(&needle))
            })
            .collect()
    }

    fn render_log(&self, frame: &mut Frame, area: Rect, top: Option<usize>) -> usize {
        if area.width == 0 || area.height == 0 {
            return 0;
        }
        let lines = self.visible_log();
        let names = sender_names(&lines);
        let peers: HashMap<&str, &str> = self
            .rooms()
            .into_iter()
            .flat_map(|(_, room)| &room.peers)
            .map(|peer| (peer.peer.transport.as_str(), peer.peer.card.name.as_str()))
            .collect();
        let blocks: Vec<(Paragraph, usize)> = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let text = message_text(line, i > 0, &names, &peers);
                let para = Paragraph::new(text).wrap(Wrap { trim: false });
                let height = para.line_count(area.width);
                (para, height)
            })
            .collect();
        let total: usize = blocks.iter().map(|(_, h)| h).sum();
        let view = usize::from(area.height);
        let max = total.saturating_sub(view);
        let top = top.unwrap_or(max).min(max);
        let mut at = 0;
        for (para, height) in blocks {
            let start = at;
            at += height;
            if at <= top {
                continue;
            }
            let row = start.saturating_sub(top);
            if row >= view {
                break;
            }
            let skip = top.saturating_sub(start);
            let rect = Rect {
                y: area.y + row as u16,
                height: (height - skip).min(view - row) as u16,
                ..area
            };
            frame.render_widget(para.scroll((skip as u16, 0)), rect);
        }
        total
    }

    fn draw_help(&self, frame: &mut Frame, area: Rect) {
        let mut lines = Vec::new();
        for (i, (title, keys)) in HELP.iter().enumerate() {
            if i > 0 {
                lines.push(Line::default());
            }
            lines.push(Line::from(*title).bold().fg(Color::Cyan));
            for (key, what) in *keys {
                lines.push(Line::from(vec![
                    Span::from(format!("  {key:<16} ")).bold(),
                    Span::from(*what),
                ]));
            }
        }
        let width = area.width.min(60);
        let height = (lines.len() as u16 + 2).min(area.height);
        let rect = area.centered(Constraint::Length(width), Constraint::Length(height));
        let mut block = Block::bordered()
            .title(" Keys ")
            .border_style(Style::new().fg(Color::Cyan));
        let inner = block.inner(rect);
        let para = Paragraph::new(lines).wrap(Wrap { trim: false });
        let total = para.line_count(inner.width) as u16;
        let max = total.saturating_sub(inner.height);
        self.help_max.set(max);
        if self.help_top < max {
            block = block.title_bottom(Line::from(" j for more ").right_aligned());
        }
        frame.render_widget(Clear, rect);
        frame.render_widget(block, rect);
        frame.render_widget(para.scroll((self.help_top.min(max), 0)), inner);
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
        mut block: Block<'static>,
        rows: &[usize],
    ) {
        let index = PANES.iter().position(|p| *p == pane).unwrap_or(0);
        let highlight = if self.focus == pane {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            Style::new().fg(Color::Cyan)
        };
        let len = rows.len();
        let sel = self.sel[index].min(len.saturating_sub(1));
        if rows.iter().sum::<usize>() > usize::from(area.height.saturating_sub(3)) {
            let count = format!(" {}/{len} ", sel + 1);
            block = block.title_bottom(Line::from(count).right_aligned());
        }
        let mut state = TableState::new()
            .with_offset(self.offsets[index].get())
            .with_selected((len > 0).then_some(sel));
        let table = table.block(block).row_highlight_style(highlight);
        frame.render_stateful_widget(table, area, &mut state);
        self.offsets[index].set(state.offset());
    }

    fn draw_sessions(&self, frame: &mut Frame, area: Rect) {
        let ids = self.zoom == Some(Pane::Sessions) || area.width >= 60;
        let rows: Vec<Row> = self
            .sessions
            .iter()
            .map(|live| {
                let dir = Path::new(&live.ov.cwd)
                    .file_name()
                    .map_or("-".into(), |name| safe(&name.to_string_lossy()));
                let name = match live.ov.name.as_str() {
                    "" => "-".into(),
                    name => safe(name),
                };
                let mut cells = vec![name, dir, live.ov.rooms.len().to_string()];
                if ids {
                    cells.push(live.ov.pid.to_string());
                    cells.push(live.ov.session.chars().take(8).collect());
                }
                Row::new(cells)
            })
            .collect();
        let heights = vec![1; rows.len()];
        let mut widths = vec![
            Constraint::Fill(1),
            Constraint::Fill(1),
            Constraint::Length(5),
        ];
        let mut titles = vec!["AGENT", "DIR", "ROOMS"];
        if ids {
            widths.extend([Constraint::Length(7), Constraint::Length(8)]);
            titles.extend(["PID", "SESSION"]);
        }
        let table = Table::new(rows, widths)
            .header(Row::new(titles).style(Style::new().add_modifier(Modifier::BOLD)));
        let block = self.block(" Sessions ".into(), Pane::Sessions);
        self.render_table(frame, area, Pane::Sessions, table, block, &heights);
    }

    fn draw_rooms(&self, frame: &mut Frame, area: Rect) {
        let rows: Vec<Row> = self
            .rooms()
            .into_iter()
            .map(|(live, room)| {
                let role = if room.joined {
                    room.role.as_str()
                } else {
                    "waiting"
                };
                Row::new([
                    safe(&room.name),
                    role.to_string(),
                    room.peers.len().to_string(),
                    live.ov.session.chars().take(8).collect(),
                ])
            })
            .collect();
        let heights = vec![1; rows.len()];
        let table = Table::new(
            rows,
            [
                Constraint::Min(10),
                Constraint::Length(8),
                Constraint::Length(6),
                Constraint::Length(8),
            ],
        )
        .header(header(["ROOM", "ROLE", "PEERS", "SESSION"]));
        let block = self.block(" Rooms ".into(), Pane::Rooms);
        self.render_table(frame, area, Pane::Rooms, table, block, &heights);
    }

    fn draw_peers(&self, frame: &mut Frame, area: Rect) {
        let selected = self.selected_room();
        let title = match selected {
            Some((_, room)) => format!(" Peers in {} ", safe(&room.name)),
            None => " Peers ".into(),
        };
        let mut block = self.block(title, Pane::Peers);
        if selected.is_some_and(|(_, room)| room.role == Role::Member) {
            block = block.title_bottom(" host relays messages and can read them ");
        }
        let peers = self.peers();
        let wrap_at = (self.zoom == Some(Pane::Peers))
            .then(|| usize::from(area.width.saturating_sub(49)).max(10));
        let mut heights = Vec::new();
        let rows: Vec<Row> = peers
            .iter()
            .map(|peer| {
                let working_on = safe(&peer.peer.card.working_on);
                let working_on: Vec<Line> = match wrap_at {
                    Some(width) => wrap(&working_on, width)
                        .into_iter()
                        .map(Line::from)
                        .collect(),
                    None => vec![Line::from(working_on)],
                };
                heights.push(working_on.len());
                let row = Row::new([
                    Text::from(safe(&peer.peer.card.name)),
                    Text::from(peer.status.as_str()),
                    Text::from(peer.conn.as_str()),
                    Text::from(
                        peer.latency_ms
                            .map(|ms| format!("{ms} ms"))
                            .unwrap_or_else(|| "-".into()),
                    ),
                    Text::from(working_on),
                ])
                .height(heights.last().map_or(1, |h| *h as u16));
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
        .header(header(["NAME", "STATUS", "CONN", "LATENCY", "WORKING ON"]));
        self.render_table(frame, area, Pane::Peers, table, block, &heights);
    }

    fn draw_pending(&self, frame: &mut Frame, area: Rect) {
        let pending = self.pending();
        if pending.is_empty() {
            let style = if self.focus == Pane::Pending {
                Style::new().fg(Color::Cyan)
            } else {
                Style::new().fg(Color::DarkGray)
            };
            frame.render_widget(Paragraph::new(" Pending approvals (0)").style(style), area);
            return;
        }
        let mut block = self.block(
            format!(" Pending approvals ({}) ", pending.len()),
            Pane::Pending,
        );
        if self.focus != Pane::Pending {
            block = block.border_style(Style::new().fg(Color::Yellow));
        }
        let rows: Vec<Row> = pending
            .iter()
            .map(|(_, room, peer)| {
                Row::new([
                    safe(&peer.peer.card.name),
                    safe(&room.name),
                    safe(&peer.peer.card.human),
                    safe(&peer.peer.card.repo),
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
        .header(header(["NAME", "ROOM", "HUMAN", "REPO"]));
        let heights = vec![1; pending.len()];
        self.render_table(frame, area, Pane::Pending, table, block, &heights);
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

fn pack(hints: &[Hint], width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let mut lines = vec![Line::default()];
    let mut used = 0;
    for (key, what) in hints {
        let len = key.chars().count() + what.chars().count() + 3;
        if used > 0 && used + len > width {
            lines.push(Line::default());
            used = 0;
        }
        used += len;
        if let Some(line) = lines.last_mut() {
            line.push_span(Span::from(format!(" {key}")).bold());
            line.push_span(Span::from(format!(" {what} ")).fg(Color::DarkGray));
        }
    }
    lines
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let mut word = word;
        loop {
            let last = lines.len() - 1;
            let line = &mut lines[last];
            let used = line.chars().count();
            let gap = usize::from(used > 0);
            let len = word.chars().count();
            if used + gap + len <= width {
                if gap == 1 {
                    line.push(' ');
                }
                line.push_str(word);
                break;
            }
            if used > 0 {
                lines.push(String::new());
                continue;
            }
            let cut = word
                .char_indices()
                .nth(width)
                .map_or(word.len(), |(i, _)| i);
            line.push_str(&word[..cut]);
            word = &word[cut..];
            if word.is_empty() {
                break;
            }
            lines.push(String::new());
        }
    }
    lines
}

fn sender_names(lines: &[&LogLine]) -> HashMap<String, String> {
    let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
    for line in lines {
        let labels = by_name.entry(card_name(&line.from)).or_default();
        if !labels.contains(&line.from.as_str()) {
            labels.push(&line.from);
        }
    }
    by_name
        .into_iter()
        .flat_map(|(name, labels)| {
            let unique = labels.len() == 1;
            labels.into_iter().map(move |label| {
                let shown = if unique { name } else { label };
                (label.to_string(), shown.to_string())
            })
        })
        .collect()
}

fn card_name(label: &str) -> &str {
    match label.rsplit_once(" (") {
        Some((name, key)) if key.ends_with(')') && !name.is_empty() => name,
        _ => label,
    }
}

fn kind_color(kind: &str) -> Color {
    match kind {
        "heads_up" => Color::Blue,
        "question" => Color::Yellow,
        "answer" => Color::Green,
        "handoff" => Color::Magenta,
        _ => Color::DarkGray,
    }
}

fn message_text(
    line: &LogLine,
    gap: bool,
    names: &HashMap<String, String>,
    peers: &HashMap<&str, &str>,
) -> Text<'static> {
    let dim = Style::new().fg(Color::DarkGray);
    if line.kind == "event" {
        let mut spans = vec![Span::styled(format!("{}  ", line.time), dim)];
        if line.room != "-" {
            spans.push(Span::styled(format!("{}  ", line.room), dim));
        }
        spans.push(Span::styled(line.body.replace('\n', " "), dim));
        return Text::from(Line::from(spans));
    }
    let mut lines = Vec::new();
    if gap {
        lines.push(Line::default());
    }
    let from = names.get(&line.from).unwrap_or(&line.from);
    let mut head = vec![
        Span::styled(line.time.clone(), dim),
        Span::from("  "),
        Span::styled(line.room.clone(), Style::new().fg(Color::Cyan)),
        Span::from("  "),
        Span::from(from.clone()).bold(),
        Span::from("  "),
        Span::styled(line.kind, Style::new().fg(kind_color(line.kind)).bold()),
    ];
    if let Some(to) = &line.to {
        let to = peers.get(to.as_str()).map_or(short(to), |name| name);
        head.push(Span::styled(format!("  to {}", safe(to)), dim));
    }
    lines.push(Line::from(head));
    lines.extend(
        line.body
            .split('\n')
            .map(|text| Line::from(text.to_string())),
    );
    for link in &line.links {
        lines.push(Line::styled(
            link.clone(),
            Style::new()
                .fg(Color::Blue)
                .add_modifier(Modifier::UNDERLINED),
        ));
    }
    Text::from(lines)
}

fn local_time(at: u64) -> String {
    jiff::Timestamp::from_second(at.min(i64::MAX as u64) as i64)
        .map(|ts| {
            ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn log_line(entry: &LogEntry) -> LogLine {
    let room = entry.room.as_deref().map_or("-".into(), safe);
    match &entry.msg {
        Some(msg) => LogLine {
            at: entry.at,
            time: local_time(entry.at),
            room,
            from: safe(&msg.from),
            to: msg.to.as_deref().map(safe),
            kind: msg.kind.as_str(),
            body: safe(msg.body.trim_end()),
            links: msg
                .links
                .iter()
                .map(|link| match &link.title {
                    Some(title) => safe(&format!("{}  {title}", link.url)),
                    None => safe(&link.url),
                })
                .collect(),
        },
        None => LogLine {
            at: entry.at,
            time: local_time(entry.at),
            room,
            from: "-".into(),
            to: None,
            kind: "event",
            body: safe(&entry.text),
            links: Vec::new(),
        },
    }
}

fn safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => skip_csi(&mut chars),
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' || c == '\u{9c}' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\u{9b}' => skip_csi(&mut chars),
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn skip_csi(chars: &mut std::str::Chars) {
    for c in chars.by_ref() {
        if ('\x40'..='\x7e').contains(&c) {
            break;
        }
    }
}

fn scrub(buf: &mut Buffer) {
    for cell in buf.content.iter_mut() {
        if cell.symbol().chars().any(char::is_control) {
            cell.set_symbol(" ");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::clock;
    use crate::proto::{Card, Link, Msg, MsgKind, Peer};
    use crate::session::ConnType;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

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
            kept: false,
            peers: Vec::new(),
        };
        let mut ov = Overview {
            session: "92741a81408b".into(),
            pid: 1957,
            identity: String::new(),
            transport: String::new(),
            rooms: Vec::new(),
            unread: 0,
            name: String::new(),
            cwd: String::new(),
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

    #[test]
    fn safe_strips_escapes_and_controls() {
        assert_eq!(safe("a\x1b[31mred\x1b[0m b"), "ared b");
        assert_eq!(safe("x\x1b]0;title\x07y\x1b]8;;u\x1b\\z"), "xyz");
        assert_eq!(safe("a\u{9b}2Jb\r\nc\x07"), "ab\nc");
        assert_eq!(safe(r"lit \e[31m \x1b["), r"lit \e[31m \x1b[");
    }

    fn entry(seq: u64, room: &str, from: &str, kind: MsgKind, body: &str) -> LogEntry {
        LogEntry {
            seq,
            at: 1_700_000_000 + seq * 60,
            room: Some(room.into()),
            text: String::new(),
            msg: Some(Msg {
                id: seq.to_string(),
                room: room.into(),
                from: from.into(),
                to: None,
                kind,
                body: body.into(),
                links: Vec::new(),
                reply_to: None,
            }),
        }
    }

    fn peer(name: &str, transport: &str, status: PeerStatus) -> PeerView {
        PeerView {
            peer: Peer {
                identity: format!("{transport}-identity"),
                transport: transport.into(),
                card: Card {
                    name: name.into(),
                    working_on: "the auth refactor".into(),
                    ..Card::default()
                },
            },
            status,
            conn: ConnType::Direct,
            latency_ms: Some(12),
        }
    }

    fn sample() -> App {
        let mut app = App::new(PathBuf::from("/nonexistent"));
        app.sessions.push(Live {
            path: PathBuf::from("/nonexistent/s1"),
            ov: Overview {
                session: "5f3a9c0e7d2b4a61aa".into(),
                pid: 4242,
                identity: String::new(),
                transport: String::new(),
                rooms: vec![RoomView {
                    id: "r1".into(),
                    name: "auth-refactor".into(),
                    role: Role::Host,
                    joined: true,
                    kept: false,
                    peers: vec![
                        peer("bob", "transportbob0123456789", PeerStatus::Active),
                        peer("carol\x1b[31m", "transportcarol", PeerStatus::Pending),
                    ],
                }],
                unread: 2,
                name: "Secretary Dih".into(),
                cwd: "/Users/zaddy/code/agent-p2p".into(),
            },
        });
        let mut long = entry(
            2,
            "auth-refactor",
            "GLaDOS (MacWorker) (a2e1a9f0c3d4b5e6)",
            MsgKind::Question,
            "First paragraph that is long enough to wrap across several lines when the terminal is narrow, so the reader never loses words.\n\nSecond paragraph after a blank line. Unicode: café, naïve, 日本語, emoji 🚀✨.",
        );
        if let Some(msg) = long.msg.as_mut() {
            msg.links = vec![
                Link {
                    url: "https://github.com/telchine/agent-p2p/pull/42".into(),
                    title: Some("PR #42".into()),
                },
                Link {
                    url: format!("https://example.com/{}", "x".repeat(150)),
                    title: None,
                },
            ];
            msg.to = Some("transportbob0123456789".into());
        }
        app.add_log(&[
            LogEntry {
                seq: 1,
                at: 1_700_000_000,
                room: Some("auth-refactor".into()),
                text: "approved Secretary Dih (a2e1a9f0c3d4b5e6)".into(),
                msg: None,
            },
            long,
            entry(
                3,
                "auth-refactor",
                "Secretary Dih (ffee001122334455)",
                MsgKind::Answer,
                "Here is \x1b[31mred\x1b[0m art \x1b]0;pwned\x07 and literal \\e[31m text.",
            ),
            entry(
                4,
                "auth-refactor",
                "Secretary Dih (ffee001122334455)",
                MsgKind::Handoff,
                "Done. Over to you.",
            ),
        ]);
        app
    }

    fn render(app: &App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buf = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                let row: String = (0..width).map(|x| buf[(x, y)].symbol()).collect();
                row.trim_end().to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn log_view_wraps_and_strips_escapes() {
        let mut app = sample();
        app.zoom = Some(Pane::Log);
        app.log_top = Some(0);
        app.add_log(&[entry(
            5,
            "auth-refactor",
            "bob (0000)",
            MsgKind::HeadsUp,
            "late",
        )]);
        let screen = render(&app, 80, 24);
        assert!(screen.contains("GLaDOS (MacWorker)  question  to bob"));
        assert!(screen.contains("Second paragraph after a blank line."));
        assert!(screen.contains("https://github.com/telchine/agent-p2p/pull/42  PR #42"));
        assert!(screen.contains("new messages below, G to follow"));
        assert!(!screen.contains("question  a2e1a9f0"));
        assert!(!screen.contains('\x1b'));
        assert!(!screen.contains("pwned"));
        let last = screen.lines().last().unwrap_or_default();
        assert!(last.contains("? help") && last.contains("q back"), "{last}");
        app.log_top = None;
        let screen = render(&app, 80, 24);
        assert!(screen.contains("Here is red art  and literal \\e[31m text."));
        assert!(screen.contains("Done. Over to you."));
    }

    #[test]
    fn footer_and_help_fit_small_screens() {
        let mut app = sample();
        for (w, h) in [(120, 40), (80, 24), (50, 15), (40, 12), (10, 3), (1, 1)] {
            for zoom in [None, Some(Pane::Log), Some(Pane::Peers)] {
                app.zoom = zoom;
                app.help = false;
                render(&app, w, h);
                app.help = true;
                render(&app, w, h);
            }
        }
        app.help = false;
        app.zoom = None;
        let screen = render(&app, 50, 15);
        assert!(screen.ends_with(" Tab pane  j/k move  Enter zoom  ? help  q quit"));
        app.help = true;
        let screen = render(&app, 50, 15);
        assert!(screen.contains("open the message log") && screen.contains("j for more"));
    }

    fn crowded() -> App {
        let mut app = sample();
        let working = "rewriting the token refresh path so expired sessions renew without a second login prompt, then the Word add-in";
        if let Some(room) = app.sessions[0].ov.rooms.first_mut() {
            room.peers = (0..15)
                .map(|i| {
                    let mut view = peer(
                        &format!("peer-{i:02}"),
                        &format!("t{i:02}"),
                        PeerStatus::Active,
                    );
                    view.peer.card.working_on = working.into();
                    view
                })
                .collect();
        }
        for i in 1..30 {
            app.sessions.push(Live {
                path: PathBuf::from(format!("/nonexistent/s{i}")),
                ov: Overview {
                    session: format!("{i:02}c0ffee00112233"),
                    pid: 5000 + i,
                    identity: String::new(),
                    transport: String::new(),
                    rooms: Vec::new(),
                    unread: 0,
                    name: format!("agent-{i:02}"),
                    cwd: format!("/Users/zaddy/code/repo-{i:02}"),
                },
            });
        }
        app
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
    }

    #[tokio::test]
    async fn long_lists_show_counts_and_zoom() {
        let mut app = crowded();
        let screen = render(&app, 120, 40);
        assert!(screen.contains(" 1/30 "), "{screen}");
        for _ in 0..20 {
            app.on_key(press(KeyCode::Char('j'))).await;
        }
        let screen = render(&app, 120, 40);
        assert!(screen.contains("agent-20") && screen.contains(" 21/30 "));
        let offset = app.offsets[0].get();
        app.on_key(press(KeyCode::Char('k'))).await;
        render(&app, 120, 40);
        assert_eq!(app.offsets[0].get(), offset);
        app.on_key(press(KeyCode::Enter)).await;
        assert!(app.zoom == Some(Pane::Sessions));
        assert!(render(&app, 120, 40).contains("agent-29"));
        assert!(!app.on_key(press(KeyCode::Esc)).await);
        assert!(app.zoom.is_none() && app.focus == Pane::Sessions && app.sel[0] == 19);
        app.focus = Pane::Peers;
        app.on_key(press(KeyCode::Char('z'))).await;
        let screen = render(&app, 120, 40);
        assert!(screen.contains("rewriting the token refresh path so expired sessions"));
        assert!(screen.contains("prompt, then the Word add-in"), "{screen}");
    }
}
