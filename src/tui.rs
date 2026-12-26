//! Native terminal interface. Only the event loop owns the terminal. A bounded
//! channel keeps streaming output off the input path and applies backpressure.
use std::{
    env,
    io::{self, IsTerminal},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use crossterm::{
    cursor::Show,
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{prelude::*, widgets::Block};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::{COMMANDS, Session, clean, split};

const MAX_INPUT: usize = 8192;
const MAX_LOG: usize = 1024 * 1024;
const MODES: [&str; 4] = ["code", "plan", "debug", "review"];

/// Wrap without splitting graphemes. Preserve whitespace and code indentation.
/// The editor and code views wrap at the edge. Prose can break at spaces.
fn wrap(text: &str, width: usize, prose: bool) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut offset = 0;
    std::iter::from_fn(move || {
        let start = offset;
        let rest = text.get(start..)?;
        let mut col = 0;
        let mut space = None;
        for (i, glyph) in rest.grapheme_indices(true) {
            if glyph == "\n" {
                offset = start + i + 1;
                return Some(start..start + i);
            }
            let cells = glyph.width();
            if col > 0 && col + cells > width {
                offset = start + space.unwrap_or(i);
                return Some(start..offset);
            }
            if prose && glyph == " " {
                space = Some(i + 1);
            }
            col += cells;
        }
        offset = text.len() + 1;
        Some(start..text.len())
    })
}

// Store one byte offset per 32 screen rows instead of two machine words per
// row. Even a 1 MiB log of empty lines needs only about 128 KiB of offsets.
const ROWS_PER_PAGE: usize = 32;
#[derive(Default)]
struct RowIndex {
    pages: Vec<u32>,
    count: usize,
    tail: usize,
}

impl RowIndex {
    fn update(&mut self, text: &str, width: usize, prose: bool) {
        // A streamed chunk can only change the last wrapped row.
        let start = self.tail;
        self.count = self.count.saturating_sub(1);
        self.pages.truncate(self.count.div_ceil(ROWS_PER_PAGE));
        for row in wrap(&text[start..], width, prose) {
            self.tail = start + row.start;
            if self.count.is_multiple_of(ROWS_PER_PAGE) {
                self.pages.push(self.tail as u32);
            }
            self.count += 1;
        }
    }
}

#[derive(Default, Clone)]
struct Editor {
    text: String,
    cursor: usize,
    rejected: bool,
}

impl Editor {
    fn set(&mut self, text: String) {
        self.rejected = false;
        self.cursor = text.len();
        self.text = text;
    }

    fn insert(&mut self, input: &str) {
        self.rejected = input.len() > MAX_INPUT - self.text.len();
        if self.rejected {
            return;
        }
        self.text.insert_str(self.cursor, input);
        let after = self.cursor + input.len();
        // Pasting combining marks can join graphemes across the insertion.
        self.cursor = self
            .text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .find(|&i| i >= after)
            .unwrap_or(self.text.len());
    }

    fn command(&self) -> (&str, &str) {
        self.text
            .trim_start()
            .strip_prefix('/')
            .map(split)
            .unwrap_or_default()
    }

    // Keys belong in the environment. Hide likely secrets as soon as they
    // enter a configuration draft, including bracketed multiline pastes.
    fn credential(&self) -> Option<usize> {
        let (cmd, args) = self.command();
        let mut rest = args;
        let count = match cmd {
            "model" => 2,
            "connect" | "provider" => 1,
            "models" => 3,
            "providers" | "setup" => 0,
            _ => return None,
        };
        for i in 0..=count {
            if rest.is_empty() {
                return None;
            }
            let (arg, tail) = split(rest);
            let invalid_filter = cmd == "models"
                && ((i == 0 && !tail.is_empty() && crate::providers::lookup(arg).is_err())
                    || (i == 2 && arg != "--live"));
            if i >= count || crate::providers::looks_like_key(arg) || invalid_filter {
                return Some(self.text.trim_end().len() - rest.len());
            }
            rest = tail;
        }
        None
    }

    fn display(&self, row: &Range<usize>) -> std::borrow::Cow<'_, str> {
        let visible = &self.text[row.clone()];
        let offset = match self.command() {
            ("memory", args) => {
                let (action, entry) = split(args);
                let (_, value) = split(entry);
                (action == "set" && !value.is_empty())
                    .then(|| self.text.trim_end().len() - value.len())
            }
            _ => self.credential(),
        };
        if let Some(offset) = offset.filter(|&n| n < row.end) {
            let (label, secret) = visible.split_at(offset.saturating_sub(row.start));
            return format!("{label}{}", "•".repeat(secret.width())).into();
        }
        visible.into()
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    fn layout(&self, width: usize) -> (Vec<Range<usize>>, usize, usize) {
        let mut rows: Vec<_> = wrap(&self.text, width, false).collect();
        let mut row = rows.partition_point(|r| r.start <= self.cursor) - 1;
        let mut col = self.text[rows[row].start..self.cursor].width();
        if col >= width {
            rows.insert(row + 1, self.cursor..self.cursor);
            row += 1;
            col = 0;
        }
        (rows, row, col)
    }
}

#[derive(Clone, Copy)]
enum Role {
    User,
    Answer,
    Advice,
    Error,
}

impl Role {
    fn prose(self) -> bool {
        matches!(self, Self::Advice | Self::Error)
    }
}

struct Entry {
    role: Role,
    text: String,
    rows: RowIndex,
}

#[derive(Default)]
struct Log {
    entries: std::collections::VecDeque<Entry>,
    width: usize,
    bytes: usize,
    scroll: usize,
    focus_advice: bool,
}

impl Log {
    fn push(&mut self, role: Role, text: &str) {
        self.focus_advice = false;
        self.entries.push_back(Entry {
            role,
            text: String::new(),
            rows: RowIndex::default(),
        });
        self.append(text);
    }

    fn append(&mut self, text: &str) {
        let Some(last) = self.entries.back_mut() else {
            return;
        };
        if matches!(last.role, Role::Advice) && last.text.is_empty() && !text.is_empty() {
            self.focus_advice = self.scroll == 0;
        }
        let old_rows = last.rows.count;
        self.bytes -= last.text.len();
        let cleaned = clean(text);
        if cleaned.contains('\t') {
            last.text.push_str(&cleaned.replace('\t', "    "));
        } else {
            last.text.push_str(&cleaned);
        }
        if last.text.len() > MAX_LOG {
            let mut cut = last.text.len() - MAX_LOG / 2;
            while !last.text.is_char_boundary(cut) {
                cut += 1;
            }
            last.text.replace_range(..cut, "…\n");
            last.rows = RowIndex::default();
        }
        self.bytes += last.text.len();
        if self.width != 0 {
            last.rows.update(&last.text, self.width, last.role.prose());
        }
        if self.scroll != 0 {
            self.scroll += last.rows.count.saturating_sub(old_rows);
        }
        while self.bytes > MAX_LOG || self.entries.len() > 128 {
            self.bytes -= self.entries.pop_front().unwrap().text.len();
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect, p: Palette) {
        let width = area.width.saturating_sub(4).max(1) as usize;
        if self.width != width {
            self.width = width;
            for item in &mut self.entries {
                item.rows = RowIndex::default();
                item.rows.update(&item.text, width, item.role.prose());
            }
        }
        // Separators belong between entries only. A phantom final row would
        // hide the last line and offer another page when the answer fits.
        let count = self
            .entries
            .iter()
            .map(|item| item.rows.count + 1)
            .sum::<usize>()
            .saturating_sub(1);
        let height = area.height as usize;
        // Long help and model lists open on their first page. Wait for the
        // current terminal width before using the wrapped row count.
        if std::mem::take(&mut self.focus_advice)
            && let Some(item) = self.entries.back()
        {
            self.scroll = item.rows.count.saturating_sub(height);
        }
        self.scroll = self.scroll.min(count.saturating_sub(height));
        let mut skip = count.saturating_sub(height + self.scroll);
        let mut y = area.y;
        for item in &self.entries {
            if skip > item.rows.count {
                skip -= item.rows.count + 1;
                continue;
            }
            let start = item
                .rows
                .pages
                .get(skip / ROWS_PER_PAGE)
                .copied()
                .unwrap_or(item.text.len() as u32) as usize;
            let tail = &item.text[start..];
            let visible = wrap(tail, width, item.role.prose())
                .skip(skip % ROWS_PER_PAGE)
                .take(item.rows.count - skip);
            for range in visible {
                if y >= area.bottom() {
                    return;
                }
                let row = Rect::new(area.x, y, area.width, 1);
                let text = &tail[range];
                let style = match item.role {
                    Role::User => {
                        fill(f, row, p.panel);
                        f.render_widget("┃".fg(p.accent), row);
                        Style::from(p.text).bold()
                    }
                    Role::Error => Style::from(p.red).bold(),
                    Role::Answer if text.starts_with('+') => p.green.into(),
                    Role::Answer if text.starts_with('-') => p.red.into(),
                    Role::Answer if text.starts_with("@@") || text.starts_with('#') => {
                        Style::from(p.accent).bold()
                    }
                    Role::Answer if text.starts_with("```") => p.muted.into(),
                    _ => p.text.into(),
                };
                f.render_widget(
                    Span::styled(text, style),
                    Rect::new(row.x + 2, y, width as u16, 1),
                );
                y += 1;
            }
            skip = 0;
            y += 1;
        }
    }
}

enum Message {
    Part(String),
    Done(Status, Result<()>),
}

// The worker owns conversation history and file snapshots. Rendering only
// needs these small fields, even when a large batch is waiting for review.
struct Status {
    mode: String,
    model: String,
    theme: String,
    motion: bool,
    pending: bool,
    provider: String,
}

impl From<&Session> for Status {
    fn from(s: &Session) -> Self {
        Self {
            mode: s.mode.clone(),
            model: clean(&s.model).replace(['\n', '\t'], " "),
            theme: s.theme.clone(),
            motion: s.motion,
            pending: s.pending(),
            provider: s.provider_label().to_owned(),
        }
    }
}

struct Request {
    input: String,
    quiet: bool,
    cancel: Arc<AtomicBool>,
    tx: mpsc::SyncSender<Message>,
}

struct Work {
    rx: Receiver<Message>,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

struct App {
    session: Status,
    requests: mpsc::SyncSender<Request>,
    startup: Option<(Session, Receiver<Request>)>,
    dir: String,
    color: bool,
    editor: Editor,
    palette_draft: Option<Editor>,
    selected: usize,
    history: Vec<String>,
    index: usize,
    draft: Editor,
    log: Log,
    work: Option<Work>,
    exit: bool,
    page: usize,
}

impl App {
    fn new(session: Session) -> Self {
        let dir = env::current_dir().unwrap_or_default();
        let home = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE"));
        let path = home
            .and_then(|h| {
                dir.strip_prefix(h)
                    .ok()
                    .map(|rel| std::path::Path::new("~").join(rel))
            })
            .unwrap_or(dir);
        let (requests, receiver) = mpsc::sync_channel(1);
        Self {
            session: Status::from(&session),
            requests,
            startup: Some((session, receiver)),
            dir: clean(&path.to_string_lossy()).replace(['\n', '\t'], " "),
            color: env::var_os("NO_COLOR").is_none(),
            editor: Editor::default(),
            palette_draft: None,
            selected: 0,
            history: vec![],
            index: 0,
            draft: Editor::default(),
            log: Log::default(),
            work: None,
            exit: false,
            page: 1,
        }
    }

    fn matches(&self) -> Vec<(&'static str, &'static str)> {
        if self.history.get(self.index) == Some(&self.editor.text) && self.palette_draft.is_none() {
            return vec![];
        }
        let Some(prefix) = self.editor.text.strip_prefix('/') else {
            return vec![];
        };
        if prefix.contains(char::is_whitespace) {
            return vec![];
        }
        let mut options: Vec<_> = COMMANDS
            .iter()
            .copied()
            .filter(|(name, _)| name.starts_with(prefix))
            .collect();
        options.sort_by_key(|(name, _)| *name != prefix);
        options
    }

    fn recall(&mut self, up: bool) {
        if self.index == self.history.len() {
            self.draft = self.editor.clone();
        }
        self.index = if up {
            self.index.saturating_sub(1)
        } else {
            (self.index + 1).min(self.history.len())
        };
        if let Some(text) = self.history.get(self.index) {
            self.editor.set(text.clone());
        } else {
            self.editor = self.draft.clone();
        }
    }

    fn submit(&mut self) {
        if self.work.is_some() || self.editor.rejected {
            return;
        }
        let input = self.editor.text.trim().to_owned();
        if input.is_empty() {
            return;
        }
        let command = split(&input).0;
        let private = matches!(
            command,
            "/memory" | "/connect" | "/provider" | "/model" | "/models" | "/providers" | "/setup"
        );
        let blocked = self.editor.credential().is_some();
        self.editor = Editor::default();
        self.draft = Editor::default();
        self.palette_draft = None;
        self.log.scroll = 0;
        self.index = self.history.len();
        if blocked {
            self.log.push(
                Role::Error,
                "Use provider and model names only. Set API keys in your environment.",
            );
            return;
        }
        match input.as_str() {
            "/quit" | "/exit" => {
                self.exit = true;
                return;
            }
            "/clear" => {
                self.log = Log::default();
                return;
            }
            "/new" => {
                self.history.clear();
                self.index = 0;
                self.log = Log::default();
            }
            _ => {}
        }
        if !private && input != "/new" && self.history.last() != Some(&input) {
            if self.history.len() == 64 {
                self.history.remove(0);
            }
            self.history.push(input.clone());
            self.index = self.history.len();
        }
        self.log
            .push(Role::User, if private { command } else { &input });
        let role = match command {
            "/help" | "/connect" | "/provider" | "/providers" | "/model" | "/models" | "/setup" => {
                Role::Advice
            }
            _ => Role::Answer,
        };
        self.log.push(role, "");
        self.start(input, false);
    }

    fn start(&mut self, input: String, quiet: bool) {
        let (tx, rx) = mpsc::sync_channel(64);
        let cancel = Arc::new(AtomicBool::new(false));
        self.work = Some(Work {
            rx,
            cancel: cancel.clone(),
            started: Instant::now(),
        });
        if let Some((mut session, receiver)) = self.startup.take() {
            // Spawn on first use, then sleep on the channel between requests.
            thread::spawn(move || {
                for request in receiver {
                    let result = session.run(
                        &request.input,
                        |chunk| {
                            if !request.quiet {
                                let _ = request.tx.send(Message::Part(chunk.to_owned()));
                            }
                        },
                        &request.cancel,
                    );
                    let _ = request
                        .tx
                        .send(Message::Done(Status::from(&session), result));
                }
            });
        }
        // If the worker stopped, dropping tx lets receive report the error.
        let _ = self.requests.send(Request {
            input,
            quiet,
            cancel,
            tx,
        });
    }

    fn receive(&mut self) -> bool {
        let Some(work) = &self.work else {
            return false;
        };
        let mut parts = String::new();
        let mut finished = false;
        let mut error = None;
        for _ in 0..256 {
            match work.rx.try_recv() {
                Ok(Message::Part(text)) => parts.push_str(&text),
                Ok(Message::Done(session, result)) => {
                    self.session = session;
                    error = result.err().map(|err| {
                        if work.cancel.load(Ordering::Relaxed) {
                            "Stopped".into()
                        } else {
                            format!("{err:#}")
                        }
                    });
                    finished = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    error = Some("Worker stopped unexpectedly".to_owned());
                    finished = true;
                    break;
                }
            }
        }
        if !parts.is_empty() {
            self.log.append(&parts);
        }
        if let Some(err) = error {
            if self.log.entries.back().is_some_and(|e| e.text.is_empty()) {
                self.log.entries.pop_back();
            }
            self.log.push(Role::Error, &err);
        }
        if finished {
            self.work = None;
        }
        finished || !parts.is_empty()
    }

    fn stop(&mut self, quit: bool) {
        if let Some(work) = &self.work {
            work.cancel.store(true, Ordering::Relaxed);
        }
        self.exit = quit || self.work.is_none();
    }

    fn handle(&mut self, event: Event) {
        if self.exit {
            return;
        }
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
            Event::Paste(text) => {
                let input =
                    clean(&text.replace("\r\n", "\n").replace('\r', "\n")).replace('\t', "    ");
                self.editor.insert(&input);
                self.selected = 0;
            }
            _ => {}
        }
    }

    fn key(&mut self, key: KeyEvent) {
        use KeyCode::*;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let choices = self.matches();
        let menu = !choices.is_empty();
        let sel = self.selected.min(choices.len().saturating_sub(1));
        self.selected = 0;
        let edit = &mut self.editor;
        match key.code {
            Char('c') if ctrl => self.stop(false),
            Char('q') if ctrl => self.stop(true),
            Char('l') if ctrl && self.work.is_none() => self.log = Log::default(),
            Char('p') if ctrl => {
                if let Some(saved) = self.palette_draft.take() {
                    *edit = saved;
                } else {
                    self.palette_draft = Some(edit.clone());
                    edit.set("/".into());
                }
            }
            Esc if self.work.is_some() => self.stop(false),
            Esc => *edit = self.palette_draft.take().unwrap_or_default(),
            PageUp => self.log.scroll = self.log.scroll.saturating_add(self.page),
            PageDown => self.log.scroll = self.log.scroll.saturating_sub(self.page),
            Up | Down if menu => {
                self.selected = if key.code == Up {
                    (sel + choices.len() - 1) % choices.len()
                } else {
                    (sel + 1) % choices.len()
                };
            }
            Up | Down => self.recall(key.code == Up),
            Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
            {
                edit.insert("\n")
            }
            Char('j') if ctrl => edit.insert("\n"),
            Tab | Enter if menu && (key.code == Tab || choices[sel].0 != &edit.text[1..]) => {
                edit.set(format!("/{} ", choices[sel].0));
                self.palette_draft = None;
            }
            Tab | BackTab if self.work.is_none() && !edit.text.starts_with('/') => {
                let i = MODES
                    .iter()
                    .position(|mode| *mode == self.session.mode)
                    .unwrap_or(0);
                let by = if key.code == BackTab {
                    MODES.len() - 1
                } else {
                    1
                };
                self.start(format!("/{}", MODES[(i + by) % MODES.len()]), true);
            }
            Enter => self.submit(),
            Home => edit.cursor = edit.text[..edit.cursor].rfind('\n').map_or(0, |i| i + 1),
            End => {
                edit.cursor += edit.text[edit.cursor..]
                    .find('\n')
                    .unwrap_or(edit.text.len() - edit.cursor)
            }
            Char('a') if ctrl => edit.cursor = 0,
            Char('e') if ctrl => edit.cursor = edit.text.len(),
            Left => edit.cursor = edit.previous(),
            Right => edit.cursor = edit.next(),
            Delete => {
                edit.rejected = false;
                edit.text.drain(edit.cursor..edit.next());
            }
            Backspace => {
                edit.rejected = false;
                let before = edit.previous();
                edit.text.drain(before..edit.cursor);
                edit.cursor = before;
            }
            Char(c)
                if !ctrl
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::ALT | KeyModifiers::SUPER)
                    && !c.is_control() =>
            {
                edit.insert(&clean(&c.to_string()))
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    base: Color,
    panel: Color,
    text: Color,
    muted: Color,
    accent: Color,
    green: Color,
    red: Color,
    gold: Color,
}

impl Palette {
    fn new(session: &Status, color: bool) -> Self {
        let rgb = |n| {
            if color {
                Color::from_u32(n)
            } else {
                Color::Reset
            }
        };
        let accent = match (session.mode.as_str(), session.theme.as_str()) {
            ("plan", _) => 0x90bcf8,
            ("review", _) => 0xdda5f0,
            ("debug", _) => 0xff9284,
            (_, "iris") => 0xbba4fc,
            (_, "ember") => 0xffae79,
            _ => 0x78d9c6,
        };
        Self {
            base: rgb(0x161514),
            panel: rgb(0x262422),
            text: rgb(0xeeeae4),
            muted: rgb(0xa6a19b),
            accent: rgb(accent),
            green: rgb(0xa3d493),
            red: rgb(0xff9384),
            gold: rgb(0xf1c079),
        }
    }
}

fn fill(f: &mut Frame, area: Rect, color: Color) {
    f.render_widget(Block::new().bg(color), area);
}

fn line(area: Rect, y: u16) -> Rect {
    Rect::new(area.x, y, area.width, 1)
}

// Fixed-width, printable ASCII. Stack AGENT over XCODE in portrait mode.
const LARGE: [[&str; 3]; 5] = [
    [
        r"    _    ____ _____ _   _ _____ ",
        r"__  __",
        r"  ____ ___  ____  _____ ",
    ],
    [
        r"   / \  / ___| ____| \ | |_   _|",
        r"\ \/ /",
        r" / ___/ _ \|  _ \| ____|",
    ],
    [
        r"  / _ \| |  _|  _| |  \| | | |  ",
        r" \  / ",
        r"| |  | | | | | | |  _|  ",
    ],
    [
        r" / ___ \ |_| | |___| |\  | | |  ",
        r" /  \ ",
        r"| |__| |_| | |_| | |___ ",
    ],
    [
        r"/_/   \_\____|_____|_| \_| |_|  ",
        r"/_/\_\",
        r" \____\___/|____/|_____|",
    ],
];
const SMALL: [[&str; 3]; 3] = [
    [r" _   __  __      ___", r"   ", r"  __  _   _   __"],
    [r"/_\ / _ |_  |\ |  | ", r" \/", r" /   / \ | \ |_ "],
    [r"| | \_| |__ | \|  | ", r" /\", r" \__ \_/ |_/ |__"],
];

struct Banner {
    rows: &'static [[&'static str; 3]],
    stacked: bool,
}

impl Banner {
    fn fit(width: u16, space: u16) -> Self {
        let (rows, stacked): (&[_], _) = match (width, space) {
            (64.., 6..) => (&LARGE, false),
            (32.., 11..) => (&LARGE, true),
            (41.., 4..) => (&SMALL, false),
            (20.., 7..) => (&SMALL, true),
            _ => (&[], false),
        };
        Self { rows, stacked }
    }

    fn height(&self) -> u16 {
        let lines = self.rows.len() as u16;
        (lines * if self.stacked { 2 } else { 1 }).max(1)
    }

    fn draw(&self, f: &mut Frame, area: Rect, p: Palette) {
        if self.rows.is_empty() {
            f.render_widget(
                Line::from("AGENTXCODE".fg(p.accent).bold()).centered(),
                line(area, area.y),
            );
        }
        for (i, &[agent, x, code]) in self.rows.iter().enumerate() {
            let y = area.y + i as u16;
            let first = agent.fg(p.muted).bold();
            let mark = x.fg(p.accent).bold();
            let rest = code.fg(p.text).bold();
            if self.stacked {
                f.render_widget(Line::from(first).centered(), line(area, y));
                f.render_widget(
                    Line::from(vec![mark, " ".into(), rest]).centered(),
                    line(area, y + self.rows.len() as u16),
                );
            } else {
                f.render_widget(
                    Line::from(vec![first, " ".into(), mark, " ".into(), rest]).centered(),
                    line(area, y),
                );
            }
        }
    }
}

fn menu(f: &mut Frame, area: Rect, items: &[(&str, &str)], selected: usize, p: Palette) {
    let height = area.height as usize;
    let skip = (selected.saturating_sub(height / 2)).min(items.len().saturating_sub(height));
    for (i, (name, description)) in items.iter().skip(skip).take(height).enumerate() {
        let row = line(area, area.y + i as u16);
        let current = i + skip == selected;
        let style = if current {
            if p.accent == Color::Reset {
                Style::new().reversed()
            } else {
                Style::new().bg(p.accent).fg(p.base)
            }
        } else {
            Style::new().bg(p.panel).fg(p.muted)
        };
        f.render_widget(ratatui::widgets::Clear, row);
        f.render_widget(Block::new().style(style), row);
        let label = format!("  /{name:<13}");
        f.render_widget(
            Line::from(vec![
                Span::styled(
                    label,
                    if current {
                        style.bold()
                    } else {
                        style.fg(p.text)
                    },
                ),
                Span::styled(*description, style),
            ]),
            row,
        );
    }
}

impl App {
    fn hints(&self, f: &mut Frame, area: Rect, p: Palette, menu: bool) {
        let mut spans: Vec<Span> = vec![];
        if self.editor.rejected {
            f.render_widget(
                "8 KiB limit · input skipped · edit or press esc".fg(p.red),
                area,
            );
            return;
        }
        if let Some(work) = &self.work {
            let tick = work.started.elapsed().as_millis() / 50;
            let frames = [
                "▁▂▄▆▄▂▁",
                "▁▁▂▄▆▄▂",
                "▂▁▁▂▄▆▄",
                "▄▂▁▁▂▄▆",
                "▆▄▂▁▁▂▄",
                "▄▆▄▂▁▁▂",
                "▂▄▆▄▂▁▁",
            ];
            let spinner = if self.session.motion {
                frames[tick as usize % frames.len()]
            } else {
                "●"
            };
            let status = if work.cancel.load(Ordering::Relaxed) {
                "  Stopping…"
            } else {
                "  esc interrupt"
            };
            spans.extend([spinner.fg(p.accent), status.fg(p.muted)]);
            f.render_widget(Line::from(spans), area);
            return;
        }
        if self.log.scroll > 0 && !menu {
            let unit = if self.log.scroll == 1 { "row" } else { "rows" };
            f.render_widget(
                format!("↓ {} {unit}   PgDn for more", self.log.scroll).fg(p.gold),
                area,
            );
            return;
        }
        if self.session.pending && !menu {
            spans.extend([
                "/diff".fg(p.gold),
                " review   ".fg(p.muted),
                "/apply".fg(p.text),
                " save   ".fg(p.muted),
                "/drop".fg(p.text),
                " discard".fg(p.muted),
            ]);
        } else if menu {
            spans.extend([
                "↑↓".fg(p.text),
                " move   ".fg(p.muted),
                "tab".fg(p.text),
                " complete   ".fg(p.muted),
                "esc".fg(p.text),
                " close".fg(p.muted),
            ]);
        } else {
            if area.width >= 56 {
                spans.extend(["ctrl+j".fg(p.text), " newline   ".fg(p.muted)]);
            }
            if area.width >= 30 {
                spans.extend(["tab".fg(p.text), " mode   ".fg(p.muted)]);
            }
            spans.extend(["ctrl+p".fg(p.text), " commands".fg(p.muted)]);
        }
        f.render_widget(Line::from(spans).right_aligned(), area);
    }

    fn draw(&mut self, f: &mut Frame) {
        let screen = f.area();
        let p = Palette::new(&self.session, self.color);
        fill(f, screen, p.base);
        if screen.width < 12 || screen.height < 8 {
            f.render_widget("Resize window".fg(p.text), screen);
            return;
        }
        let home = self.log.entries.is_empty();
        let pad = if screen.width < 44 { 1 } else { 2 };
        let width = (screen.width - 2 * pad).min(if home { 75 } else { 112 });
        let left = (screen.width - width) / 2;
        let content = (width - 4) as usize;
        let (rows, caret, col) = self.editor.layout(content);
        let visible = rows
            .len()
            .min(6)
            .min((screen.height.saturating_sub(10) as usize).max(1));
        let start = (caret + 1).saturating_sub(visible);
        let compact = screen.height < 13;
        let height = visible as u16 + if compact { 2 } else { 5 };
        let bottom = screen.height - 1;
        let choices = self.matches();
        let space = bottom - height;
        let top = if home && choices.is_empty() {
            let banner = Banner::fit(width, space);
            let logo_height = banner.height();
            let available = space.saturating_sub(logo_height + 2);
            let gap = available.clamp(1, 2);
            let y = available / 2;
            if space >= logo_height + gap {
                banner.draw(f, Rect::new(left, y, width, logo_height), p);
            }
            (y + logo_height + gap).min(space)
        } else {
            space
        };
        let area = Rect::new(left, top, width, height);
        self.page = top.saturating_sub(2).max(1) as usize;
        if !home {
            self.log
                .draw(f, Rect::new(left, 1, width, top.saturating_sub(1)), p);
        }
        if !choices.is_empty() {
            let h = top.min(8).min(choices.len() as u16);
            menu(
                f,
                Rect::new(left, top - h, width, h),
                &choices,
                self.selected.min(choices.len() - 1),
                p,
            );
        }
        let card = Rect::new(left, top, width, height - 1);
        fill(f, card, p.panel);
        for y in top..card.bottom() {
            let edge = if compact {
                "┃"
            } else if y == top {
                "╻"
            } else if y == card.bottom() - 1 {
                "╹"
            } else {
                "┃"
            };
            f.render_widget(edge.fg(p.accent), line(card, y));
        }

        let first_row = top + u16::from(!compact);
        let inner = Rect::new(left + 2, first_row, content as u16, visible as u16);
        if self.editor.text.is_empty() {
            let hint = match (home, content) {
                (_, 0..=12) => "Ask…",
                (true, 48..) => "Ask anything…  \"How is this project structured?\"",
                (true, _) => "Ask anything…",
                (false, 35..) => "Ask a follow-up or type / for tools",
                (false, 24..) => "Follow up or / for tools",
                (false, _) => "Follow up…",
            };
            f.render_widget(hint.fg(p.muted), inner);
        } else {
            for (i, range) in rows[start..start + visible].iter().enumerate() {
                f.render_widget(
                    Span::styled(self.editor.display(range), p.text),
                    line(inner, first_row + i as u16),
                );
            }
        }
        f.set_cursor_position((inner.x + col as u16, first_row + (caret - start) as u16));
        let mode = match self.session.mode.as_str() {
            "plan" => "Plan",
            "debug" => "Debug",
            "review" => "Review",
            _ => "Code",
        };
        let mut info = vec![
            mode.fg(p.accent).bold(),
            "  ".into(),
            self.session.provider.as_str().fg(p.text),
        ];
        if content > mode.len() + self.session.provider.width() + 5 {
            info.extend(["  ".into(), self.session.model.as_str().fg(p.muted)]);
        }
        let meta = Line::from(info);
        f.render_widget(meta, line(inner, card.bottom() - 1 - u16::from(!compact)));
        self.hints(f, line(area, card.bottom()), p, !choices.is_empty());
        if home && choices.is_empty() && area.bottom() + 2 < bottom && width >= 44 {
            let text = if width < 59 {
                "  Use /files to explore your project"
            } else {
                "  Use /files to explore your project without a model"
            };
            f.render_widget(
                Line::from(vec!["✦ Tip".fg(p.gold), text.fg(p.muted)]).centered(),
                line(area, area.bottom() + 2),
            );
        }

        let label = if screen.width >= 44 {
            concat!("AGENTXCODE  v", env!("CARGO_PKG_VERSION"))
        } else {
            "AGENTXCODE"
        };
        let footer = Rect::new(pad, bottom, screen.width - 2 * pad, 1);
        f.render_widget(Line::from(label.fg(p.muted)).right_aligned(), footer);
        let room = footer.width.saturating_sub(label.width() as u16 + 2);
        if room > 0 {
            f.render_widget(
                self.dir.as_str().fg(p.muted),
                Rect::new(pad, bottom, room, 1),
            );
        }
    }
}

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            Show,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

pub fn run(session: Session) -> Result<()> {
    ensure!(
        io::stdin().is_terminal()
            && io::stdout().is_terminal()
            && env::var("TERM").as_deref() != Ok("dumb"),
        "agentxcode needs an interactive terminal. Use agentxcode run for scripts."
    );
    terminal::enable_raw_mode()?;
    let _restore = Restore;
    execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut app = App::new(session);
    let mut redraw = true;
    loop {
        redraw |= app.receive();
        if app.exit && app.work.is_none() {
            break;
        }
        if redraw {
            terminal.draw(|f| app.draw(f))?;
        }
        // Block while idle. During requests, coalesce chunks and draw only
        // changed cells, with an optional 20 Hz activity indicator.
        // Check once early so quick local commands don't wait a full frame.
        let delay = if app
            .work
            .as_ref()
            .is_some_and(|w| w.started.elapsed() < Duration::from_millis(8))
        {
            Duration::from_millis(4)
        } else {
            Duration::from_millis(50)
        };
        if app.work.is_none() || event::poll(delay)? {
            app.handle(event::read()?);
            redraw = true;
        } else {
            redraw = app.session.motion;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn app() -> App {
        App::new(Session::new(".".into(), ".state".into()))
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let buf = terminal.backend().buffer();
        if !app.color {
            for cell in buf.content() {
                assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset));
            }
        }
        buf.content()
            .chunks(w as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn home_and_small_screens() {
        let mut app = app();
        let frame = screen(&mut app, 100, 28);
        assert!(
            frame.contains("AGENTXCODE")
                && frame.contains(LARGE[1][0])
                && frame.contains("Ask anything")
        );
        assert!(
            frame.contains("Code")
                && frame.contains("ctrl+p")
                && frame.contains(&app.session.provider)
        );
        app.color = false;
        for (w, h) in [(1, 1), (12, 8), (15, 10), (24, 20), (49, 12), (80, 24)] {
            app.editor.set("".into());
            screen(&mut app, w, h);
            app.editor.set("/".into());
            screen(&mut app, w, h);
            app.editor.set("雪\n".repeat(20));
            screen(&mut app, w, h);
        }
    }

    #[test]
    fn ascii_banner_and_provider_fit_desktop_and_phone() {
        assert!(
            LARGE
                .into_iter()
                .chain(SMALL)
                .flatten()
                .all(|part| part.bytes().all(|b| (b' '..=b'~').contains(&b)))
        );
        let mut app = app();
        app.session.provider = "anthropic".into();
        app.session.model = "test-model".into();
        for (w, h) in [(100, 28), (36, 18)] {
            let frame = screen(&mut app, w, h);
            assert!(frame.contains("AGENTXCODE"));
            assert!(frame.contains("Code  anthropic  test-model"));
            for part in LARGE[1] {
                assert!(frame.contains(part), "{frame}");
            }
        }
    }

    #[test]
    fn phone_rotation_and_keyboard_resize_preserve_cursor_and_session() {
        let mut app = app();
        app.log.push(Role::User, "/tasks");
        app.log.push(Role::Answer, "Verify mobile layout");
        let draft = format!("{}\n雪👩‍💻e\u{301}", "check this change ".repeat(4));
        app.handle(Event::Paste(draft.clone()));
        let mut terminal = Terminal::new(TestBackend::new(40, 42)).unwrap();
        for (w, h) in [(40, 42), (32, 15), (72, 14), (124, 36), (40, 42)] {
            terminal.backend_mut().resize(w, h);
            terminal.draw(|frame| app.draw(frame)).unwrap();
            let cursor = terminal.get_cursor_position().unwrap();
            let width = (w - if w < 44 { 2 } else { 4 }).min(112);
            let left = (w - width) / 2 + 2;
            assert_eq!(cursor.x, left + 5);
            assert!(cursor.y < h);
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(left, cursor.y)].symbol(), "雪");
            assert_eq!(buffer[(left + 2, cursor.y)].symbol(), "👩‍💻");
            assert_eq!(app.editor.text, draft);
            assert_eq!(app.log.entries.back().unwrap().text, "Verify mobile layout");
        }
    }

    #[test]
    fn paste_is_multiline_text_and_editing_is_grapheme_aware() {
        let mut app = app();
        app.handle(Event::Paste("/plan\r\ne\u{301}雪👩‍💻".to_owned()));
        assert!(app.work.is_none());
        assert_eq!(app.editor.text, "/plan\ne\u{301}雪👩‍💻");
        app.key(KeyCode::Backspace.into());
        app.key(KeyCode::Left.into());
        app.key(KeyCode::Backspace.into());
        assert_eq!(app.editor.text, "/plan\n雪");
        app.key(KeyCode::Delete.into());
        assert_eq!(app.editor.text, "/plan\n");
        app.editor.set("abcd雪".into());
        let (_, row, col) = app.editor.layout(6);
        assert_eq!((row, col), (1, 0));
        app.editor.insert(&"雪".repeat(MAX_INPUT));
        assert!(app.editor.rejected);
        assert_eq!(app.editor.text, "abcd雪");
    }

    #[test]
    fn memory_value_is_masked_until_cleared() {
        let mut app = app();
        app.handle(Event::Paste(
            "/memory   set  token  secret-key\n秘密".into(),
        ));
        let frame = screen(&mut app, 80, 24);
        assert!(frame.contains("token") && frame.contains("••••"));
        assert!(!frame.contains("secret-key") && !frame.contains("秘"));
        assert!(app.work.is_none());
        app.key(KeyCode::Esc.into());
        assert!(app.editor.text.is_empty() && app.history.is_empty());
    }

    #[test]
    fn configuration_keys_are_hidden_blocked_and_never_recalled() {
        for input in [
            "/connect openai sk-INVALID_SECRET",
            " /provider sk-INVALID_SECRET ",
            "/model openai\nsk-INVALID_SECRET",
            "/models INVALID_SECRET extra",
            "/model openai/SK-INVALID_SECRET",
            "/models openai sk-INVALID_SECRET --live",
            "/connect http://127.0.0.1:11434/v1?key=INVALID_SECRET",
        ] {
            let mut app = app();
            app.handle(Event::Paste(input.into()));
            let frame = screen(&mut app, 36, 18);
            assert!(frame.contains("•••"), "{frame}");
            assert!(!frame.contains("INVALID_SECRET"), "{frame}");
            app.submit();
            assert!(app.work.is_none() && app.history.is_empty());
            let frame = screen(&mut app, 36, 18);
            assert!(frame.contains("API") && !frame.contains("INVALID_SECRET"));
        }
        let mut app = app();
        for input in [
            "/connect openai",
            "/provider http://127.0.0.1:1234/v1",
            "/model local qwen3:8b",
            "/models anthropic",
            "/models openai gpt",
            "/models openai --live",
            "/models openai gpt --live",
            "/model gpt-4.1-mini",
            "/model openai gpt-4.1-mini",
        ] {
            app.editor.set(input.into());
            assert!(app.editor.credential().is_none());
            assert!(screen(&mut app, 80, 24).contains(input));
        }
    }

    #[test]
    fn palette_tab_and_recall_preserve_the_draft() {
        let mut app = app();
        app.editor.set("unsent".into());
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        app.handle(Event::Paste("fil".into()));
        assert!(screen(&mut app, 80, 24).contains("/files"));
        app.key(KeyCode::Esc.into());
        assert_eq!(app.editor.text, "unsent");
        app.history = vec!["/plan".into(), "/files".into()];
        app.index = 2;
        app.key(KeyCode::Up.into());
        app.key(KeyCode::Up.into());
        assert_eq!(app.editor.text, "/plan");
        app.key(KeyCode::Down.into());
        app.key(KeyCode::Down.into());
        assert_eq!(app.editor.text, "unsent");
        app.editor.set("/fil".into());
        app.key(KeyCode::Tab.into());
        assert_eq!(app.editor.text, "/files ");
    }

    #[test]
    fn sparse_index_handles_newline_floods_and_streamed_prose() {
        let mut text = "\n".repeat(64 * 1024);
        let mut index = RowIndex::default();
        index.update(&text, 16, true);
        assert_eq!(index.count, text.len() + 1);
        assert_eq!(index.pages.len(), index.count.div_ceil(ROWS_PER_PAGE));

        text.clear();
        let mut index = RowIndex::default();
        for _ in 0..70 {
            for chunk in ["Local model ", "server", " offline\n"] {
                text.push_str(chunk);
                index.update(&text, 16, true);
            }
        }
        let rows: Vec<_> = wrap(&text, 16, true).collect();
        assert_eq!(&text[rows[0].clone()], "Local model ");
        assert_eq!(&text[rows[1].clone()], "server offline");
        assert_eq!(index.count, rows.len());
        for (page, &offset) in index.pages.iter().enumerate() {
            assert_eq!(offset as usize, rows[page * ROWS_PER_PAGE].start);
        }
    }

    #[test]
    fn exact_page_has_no_phantom_last_row() {
        let mut app = app();
        app.log.push(Role::User, "/models");
        app.log
            .push(Role::Advice, "first\n2\n3\n4\n5\n6\n7\n8\n9\nlast");
        let frame = screen(&mut app, 36, 18);
        assert!(frame.contains("first") && frame.contains("last"));
        assert_eq!(app.log.scroll, 0);
    }

    #[test]
    fn log_reflows_and_stays_bounded() {
        let mut app = app();
        app.log.push(Role::User, "/diff");
        app.log.push(Role::Answer, "old\n");
        app.log.append(&"a\n".repeat(80));
        app.log.append("+latest");
        assert!(screen(&mut app, 80, 24).contains("+latest"));
        for _ in 0..10 {
            app.key(KeyCode::PageUp.into());
        }
        assert!(screen(&mut app, 50, 20).contains("old"));
        for _ in 0..150 {
            app.log.push(Role::Answer, "line");
        }
        assert!(app.log.entries.len() <= 128);
        app.log.append(&"🧭".repeat(MAX_LOG / 4 + 1));
        assert!(app.log.bytes <= MAX_LOG);
    }

    fn wait_for_response(app: &mut App) {
        let until = Instant::now() + Duration::from_secs(3);
        while app.work.is_some() && Instant::now() < until {
            app.receive();
            thread::sleep(Duration::from_millis(1));
        }
        assert!(app.work.is_none());
    }

    #[test]
    fn worker_preserves_session_and_opens_help_at_the_first_page() {
        let mut app = app();
        for input in ["/todo Check phone layout", "/tasks", "/help"] {
            app.editor.set(input.into());
            app.submit();
            wait_for_response(&mut app);
            if input == "/tasks" {
                assert!(
                    app.log
                        .entries
                        .back()
                        .unwrap()
                        .text
                        .contains("Check phone layout")
                );
            }
        }
        let first = screen(&mut app, 36, 18);
        assert!(first.contains(COMMANDS[0].0) && first.contains("PgDn"));
        let offset = app.log.scroll;
        app.key(KeyCode::PageDown.into());
        let next = screen(&mut app, 36, 18);
        assert!(app.log.scroll < offset && next != first);
    }

    #[test]
    fn mode_switch_round_trip_and_clear() {
        let mut app = app();
        app.session.mode = "code".to_owned();
        app.key(KeyCode::Tab.into());
        wait_for_response(&mut app);
        assert_eq!(app.session.mode, "plan");
        app.log.push(Role::User, "draft");
        app.editor.set("/clear".into());
        app.key(KeyCode::Enter.into());
        assert!(app.log.entries.is_empty());
        assert_eq!(app.session.mode, "plan");
    }
}
