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

use crate::{
    COMMANDS, Session, clean,
    providers::{self, Provider},
    split,
};
#[path = "dialogs.rs"]
mod dialogs;
#[path = "picker.rs"]
mod picker;
use dialogs::Flow;
use picker::{Item, Kind, Outcome, Picker};

const MAX_INPUT: usize = 8192;
const MAX_LOG: usize = 1024 * 1024;
const MODES: [&str; 2] = ["code", "plan"];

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
        self.rejected = text.len() > MAX_INPUT;
        self.text = if self.rejected {
            String::new()
        } else {
            clean(&text)
        };
        self.cursor = self.text.len();
    }

    fn insert(&mut self, input: &str) {
        self.rejected = input.len() > MAX_INPUT.saturating_sub(self.text.len());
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

    // Keys belong only in the credential dialog or environment. Hide likely secrets as soon as they
    // enter a configuration draft, including bracketed multiline pastes.
    fn credential(&self) -> Option<usize> {
        if crate::context::guard_text(&self.text).is_err() {
            return Some(0);
        }
        let (cmd, args) = self.command();
        let mut rest = args;
        let count = match cmd {
            "model" => 2,
            "connect" | "auth" | "login" | "provider" => 1,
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

struct Listing {
    service: Provider,
    base: Option<String>,
    ids: Vec<String>,
}

enum Job {
    Run(String),
    Discover(Provider, Option<String>, Option<String>),
    Shell(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Effect {
    Prompt,
    Output,
    Quiet,
    Discover,
    Fresh,
    Restore,
    Undo,
    Redo,
    Preview,
}

enum Message {
    Part(String),
    Done(Box<Session>, Result<Option<Listing>>),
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
    job: Job,
    session: Box<Session>,
    quiet: bool,
    cancel: Arc<AtomicBool>,
    tx: mpsc::SyncSender<Message>,
}

struct Work {
    effect: Effect,
    rx: Receiver<Message>,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

struct App {
    session: Status,
    requests: mpsc::SyncSender<Request>,
    startup: Option<Receiver<Request>>,
    idle: Option<Box<Session>>,
    modal: Option<Picker>,
    flow: Flow,
    leader: bool,
    editing: bool,
    copy: Option<String>,
    recent_models: Vec<String>,
    mention: Option<usize>,
    dir: String,
    color: bool,
    editor: Editor,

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
    fn project_label(dir: &std::path::Path) -> String {
        let home = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE"));
        let path = home
            .and_then(|h| {
                dir.strip_prefix(h)
                    .ok()
                    .map(|rel| std::path::Path::new("~").join(rel))
            })
            .unwrap_or_else(|| dir.to_owned());
        clean(&path.to_string_lossy()).replace(['\n', '\t'], " ")
    }

    fn new(session: Session) -> Self {
        let dir = Self::project_label(&session.root);
        let (requests, receiver) = mpsc::sync_channel(1);
        Self {
            session: Status::from(&session),
            requests,
            startup: Some(receiver),
            idle: Some(Box::new(session)),
            modal: None,
            flow: Flow::default(),
            leader: false,
            editing: false,
            copy: None,
            recent_models: vec![],
            mention: None,
            dir,
            color: env::var_os("NO_COLOR").is_none(),
            editor: Editor::default(),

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
        if self.history.get(self.index) == Some(&self.editor.text) {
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
        let blocked = self.editor.credential().is_some();
        self.editor = Editor::default();
        self.draft = Editor::default();
        self.log.scroll = 0;
        self.index = self.history.len();
        if blocked {
            self.log.push(
                Role::Error,
                "Use /connect and enter an API key only in its masked field.",
            );
            return;
        }
        if let Some(line) = input.strip_prefix('/') {
            let (name, arg) = split(line);
            match crate::session::canonical(name) {
                Some(cmd) => self.command(cmd, arg),
                None => self.log.push(
                    Role::Error,
                    "Unknown command. Type / for commands or Ctrl+P for actions.",
                ),
            }
            return;
        }
        if let Some(command) = input.strip_prefix('!') {
            self.confirm_shell(command.trim());
            return;
        }
        if self.session.pending {
            self.editor.set(input);
            self.review_changes();
            return;
        }
        if let Some(s) = &self.idle
            && let Ok(p) = s.provider()
            && !p.local()
            && (s.model == "auto" || !s.ready(p))
        {
            self.editor.set(input);
            self.open_provider(p, false);
            return;
        }
        if self.history.last() != Some(&input) {
            if self.history.len() == 64 {
                self.history.remove(0);
            }
            self.history.push(input.clone());
        }
        self.index = self.history.len();
        self.log.push(Role::User, &input);
        self.log.push(Role::Answer, "");
        self.launch(Job::Run(input), Effect::Prompt);
    }

    fn action(&mut self, input: String, effect: Effect) {
        self.log.scroll = 0;
        if !matches!(effect, Effect::Fresh | Effect::Restore | Effect::Quiet) {
            self.log.push(Role::Advice, "");
        }
        self.launch(Job::Run(input), effect);
    }

    // The session moves to one sleeping worker only while a request is in
    // progress. Modal input and secrets never share a protocol with chat text.
    fn launch(&mut self, job: Job, effect: Effect) {
        let Some(session) = self.idle.take() else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(64);
        let cancel = Arc::new(AtomicBool::new(false));
        self.work = Some(Work {
            rx,
            cancel: cancel.clone(),
            started: Instant::now(),
            effect,
        });
        if let Some(receiver) = self.startup.take() {
            thread::spawn(move || {
                for Request {
                    mut session,
                    job,
                    quiet,
                    cancel,
                    tx,
                } in receiver
                {
                    let result = match job {
                        Job::Run(input) => session
                            .run(
                                &input,
                                |chunk| {
                                    if !quiet {
                                        let _ = tx.send(Message::Part(chunk.to_owned()));
                                    }
                                },
                                &cancel,
                            )
                            .map(|()| None),
                        Job::Discover(service, base, pending_key) => {
                            if service.local() {
                                crate::model::models(base.as_deref(), &cancel).map(|(url, ids)| {
                                    Some(Listing {
                                        service,
                                        base: Some(url),
                                        ids,
                                    })
                                })
                            } else {
                                service
                                    .live_ids(
                                        pending_key.as_deref().or_else(|| session.key_for(service)),
                                        &cancel,
                                    )
                                    .map(|ids| {
                                        Some(Listing {
                                            service,
                                            base: None,
                                            ids,
                                        })
                                    })
                            }
                        }
                        Job::Shell(command) => {
                            crate::external::shell(&session.root, &command, &cancel).map(|reply| {
                                let _ = tx.send(Message::Part(reply));
                                None
                            })
                        }
                    };
                    let _ = tx.send(Message::Done(session, result));
                }
            });
        }
        let quiet = matches!(effect, Effect::Quiet | Effect::Fresh | Effect::Restore);
        let _ = self.requests.send(Request {
            session,
            job,
            quiet,
            cancel,
            tx,
        });
    }

    fn receive(&mut self) -> bool {
        let Some(work) = &self.work else { return false };
        let mut parts = String::new();
        let mut done = None;
        let effect = work.effect;
        for _ in 0..256 {
            match work.rx.try_recv() {
                Ok(Message::Part(text)) => parts.push_str(&text),
                Ok(Message::Done(session, result)) => {
                    self.session = Status::from(session.as_ref());
                    self.idle = Some(session);
                    done = Some(result);
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err(anyhow::anyhow!("Worker stopped. Restart agentxcode.")));
                    break;
                }
            }
        }
        let stopped = work.cancel.load(Ordering::Relaxed);
        if !parts.is_empty() {
            self.log.append(&parts);
        }
        let Some(result) = done else {
            return !parts.is_empty();
        };
        self.work = None;
        if self.exit {
            return true;
        }
        if self.log.entries.back().is_some_and(|e| e.text.is_empty()) {
            self.log.entries.pop_back();
        }
        match result {
            _ if stopped && effect == Effect::Discover => {
                self.flow = Flow::default();
                self.log.push(Role::Advice, "Stopped");
            }
            Ok(Some(listing)) if !stopped => self.listed(listing),
            Err(_) if stopped => self.log.push(Role::Advice, "Stopped"),
            Err(err) if matches!(effect, Effect::Discover) => self.unavailable(&format!("{err}")),
            Err(err) => {
                if effect == Effect::Prompt
                    && self.session.model == "auto"
                    && self.session.provider == "local"
                    && self.editor.text.is_empty()
                    && (err.to_string().contains("/connect")
                        || err.to_string().contains("local model"))
                {
                    if let Some(prompt) = self.history.last() {
                        self.editor.set(prompt.clone());
                    }
                    self.connect("Choose a provider");
                }
                self.log.push(Role::Error, &format!("{err:#}"));
            }
            Ok(_) => match effect {
                Effect::Fresh => self.clear_view(),
                Effect::Restore => self.show_session(),
                Effect::Undo => {
                    if let Some(s) = self.idle.as_mut()
                        && let Some(prompt) = s.restored_prompt.take()
                    {
                        self.editor.set(prompt);
                    }
                }
                Effect::Redo => self.editor = Editor::default(),
                Effect::Prompt | Effect::Preview if self.session.pending => {
                    self.log.scroll = 0;
                    self.review_changes();
                }
                _ => {}
            },
        }
        true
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
        if self.modal.is_some() {
            if let Event::Key(key) = event
                && key.code == KeyCode::Char('q')
                && key.modifiers.contains(KeyModifiers::CONTROL)
            {
                self.stop(true);
                return;
            }
            let modal = self.modal.as_mut().unwrap();
            let outcome = match event {
                Event::Key(key) => modal.key(key),
                Event::Paste(text) => {
                    modal.paste(&text);
                    Outcome::Stay
                }
                Event::Mouse(event) => modal.mouse(event),
                _ => Outcome::Stay,
            };
            self.outcome(outcome);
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
        if self.modal.is_some() {
            self.handle(Event::Key(key));
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.leader {
            self.leader = false;
            match key.code {
                Char('m') => self.command("models", ""),
                Char('a') => self.command("agents", ""),
                Char('l') => self.command("sessions", ""),
                Char('u') => self.command("undo", ""),
                Char('r') => self.command("redo", ""),
                Char('n') => self.command("new", ""),
                Char('e') => self.command("editor", ""),
                Char('t') => self.command("themes", ""),
                _ => {}
            }
            return;
        }
        if self.work.is_none() {
            match key.code {
                Char('x') if ctrl => {
                    self.leader = true;
                    return;
                }
                Char('p') if ctrl => {
                    self.actions();
                    return;
                }
                Char('o') if ctrl => {
                    self.command("sessions", "");
                    return;
                }
                F(2) => {
                    self.cycle_model();
                    return;
                }
                Char('@')
                    if !ctrl
                        && self.editor.text[..self.editor.cursor]
                            .chars()
                            .next_back()
                            .is_none_or(char::is_whitespace) =>
                {
                    let pos = self.editor.cursor;
                    self.editor.insert("@");
                    if !self.editor.rejected {
                        self.mention = Some(pos);
                        self.files();
                    }
                    return;
                }
                _ => {}
            }
        }
        let choices = self.matches();
        let menu = !choices.is_empty();
        let sel = self.selected.min(choices.len().saturating_sub(1));
        self.selected = 0;
        let edit = &mut self.editor;
        match key.code {
            Char('c') if ctrl => self.stop(false),
            Char('q') if ctrl => self.stop(true),
            Char('l') if ctrl && self.work.is_none() => self.log = Log::default(),
            Esc if self.work.is_some() => self.stop(false),
            Esc => *edit = Editor::default(),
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
                if key.modifiers.intersects(
                    KeyModifiers::ALT | KeyModifiers::SHIFT | KeyModifiers::CONTROL,
                ) =>
            {
                edit.insert("\n")
            }
            Char('j') if ctrl => edit.insert("\n"),
            Tab if menu => edit.set(format!("/{} ", choices[sel].0)),
            Enter if menu && self.work.is_none() => {
                edit.set(format!("/{}", choices[sel].0));
                self.submit();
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
                self.action(format!("/{}", MODES[(i + by) % MODES.len()]), Effect::Quiet);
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
        if self.leader {
            f.render_widget(
                "m models  a agents  l sessions  n new  e editor  u undo  r redo".fg(p.accent),
                area,
            );
            return;
        }
        if self.session.pending && !menu {
            spans.extend(["ctrl+p".fg(p.gold), "  Review changes".fg(p.muted)]);
        } else if menu {
            spans.extend([
                "↑↓".fg(p.text),
                " move   ".fg(p.muted),
                "enter".fg(p.text),
                " select   ".fg(p.muted),
                "esc".fg(p.text),
                " close".fg(p.muted),
            ]);
        } else {
            if area.width >= 56 {
                spans.extend(["ctrl+j".fg(p.text), " newline   ".fg(p.muted)]);
            }
            if area.width >= 30 {
                spans.extend(["tab".fg(p.text), " agents   ".fg(p.muted)]);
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
            "explore" => "Explore",
            _ => "Build",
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
        if home && choices.is_empty() && area.bottom() + 1 < bottom && width >= 24 {
            let text = if width < 38 {
                "  /connect · /models"
            } else if width < 63 {
                "  /connect provider · /models"
            } else {
                "  /connect a provider, /models to choose, @ to attach a file"
            };
            f.render_widget(
                Line::from(vec!["✦ Tip".fg(p.gold), text.fg(p.muted)]).centered(),
                line(area, (area.bottom() + 2).min(bottom - 1)),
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
        if let Some(modal) = &mut self.modal {
            modal.draw(f, p);
        }
    }
}

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            event::DisableMouseCapture,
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
    let mut mouse = false;
    loop {
        redraw |= app.receive();
        if app.exit && app.work.is_none() {
            break;
        }
        if app.editing {
            app.editing = false;
            execute!(
                io::stdout(),
                event::DisableMouseCapture,
                DisableBracketedPaste,
                Show,
                LeaveAlternateScreen
            )?;
            mouse = false;
            terminal::disable_raw_mode()?;
            let root = &app.idle.as_ref().unwrap().root;
            let result = crate::external::edit(root, &app.editor.text);
            terminal::enable_raw_mode()?;
            execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
            terminal.clear()?;
            match result {
                Ok(text) => app.editor.set(text),
                Err(err) => app.log.push(Role::Error, &format!("{err:#}")),
            }
            redraw = true;
        }
        if let Some(text) = app.copy.take() {
            use base64::{Engine, engine::general_purpose::STANDARD};
            use std::io::Write;
            write!(io::stdout(), "\x1b]52;c;{}\x07", STANDARD.encode(text))?;
            io::stdout().flush()?;
        }
        if app.modal.is_some() != mouse {
            mouse = !mouse;
            if mouse {
                execute!(io::stdout(), event::EnableMouseCapture)?;
            } else {
                execute!(io::stdout(), event::DisableMouseCapture)?;
            }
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
            frame.contains("Build")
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
            assert!(frame.contains("Build  anthropic  test-model"));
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
            "accidentally pasted sk-INVALID_SECRET_12345678901234567890",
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
    fn restored_drafts_and_file_shortcuts_respect_prompt_limits() {
        let mut app = app();
        app.editor.set("\x1b[31ma\nb".into());
        assert_eq!(app.editor.text, "a\nb");
        app.editor.set("a".repeat(MAX_INPUT + 1));
        assert!(app.editor.rejected && app.editor.text.is_empty());
        app.editor.set(" ".repeat(MAX_INPUT));
        app.key(KeyCode::Char('@').into());
        assert!(app.modal.is_none() && app.mention.is_none());
        app.editor.set("Explain ".into());
        app.key(KeyCode::Char('@').into());
        app.handle(Event::Paste("missing file.rs#3-7".into()));
        app.key(KeyCode::Enter.into());
        assert_eq!(app.editor.text, "Explain @\"missing file.rs\"#3-7");
    }

    #[test]
    fn masked_key_and_model_choice_are_transactional() {
        let mut app = app();
        let provider = providers::lookup("mimo").unwrap();
        app.editor.set("my draft".into());
        for confirm in [false, true] {
            app.command("connect", "mimo");
            if app.modal.as_ref().unwrap().kind == Kind::Actions {
                app.key(KeyCode::Down.into());
                app.key(KeyCode::Enter.into());
            }
            assert_eq!(app.modal.as_ref().unwrap().kind, Kind::Key);
            app.handle(Event::Paste("dummy-test-secret".into()));
            assert!(!screen(&mut app, 36, 19).contains("dummy"));
            app.key(KeyCode::Enter.into());
            assert_eq!(app.modal.as_ref().unwrap().kind, Kind::Models);
            app.handle(Event::Paste("mimo-v2.6-flash".into()));
            app.key(KeyCode::Enter.into());
            assert_eq!(app.modal.as_ref().unwrap().kind, Kind::Confirm);
            assert_eq!(app.idle.as_ref().unwrap().key_for(provider), None);
            if confirm {
                app.key(KeyCode::Down.into());
            }
            app.key(KeyCode::Enter.into());
            assert!(app.modal.is_none() && app.work.is_none());
            assert_eq!(app.editor.text, "my draft");
            assert_eq!(
                app.idle.as_ref().unwrap().key_for(provider),
                confirm.then_some("dummy-test-secret")
            );
            assert!(app.history.is_empty());
        }
        assert_eq!(app.session.model, "mimo-v2.6-flash");
        app.actions();
        app.outcome(Outcome::Submit("forget".to_owned()));
        assert_eq!(app.session.provider, "local");
        assert!(app.idle.as_ref().unwrap().key_for(provider).is_none());
    }

    #[test]
    fn returning_to_a_short_result_resets_the_scroll_offset() {
        let mut app = app();
        app.log.push(Role::Advice, &"preview\n".repeat(30));
        screen(&mut app, 36, 19);
        assert!(app.log.scroll > 0);
        app.action("/tasks".into(), Effect::Output);
        wait_for_response(&mut app);
        let result = app.log.entries.back().unwrap().text.clone();
        assert!(screen(&mut app, 36, 19).contains(result.trim()));
    }

    #[test]
    fn palette_tab_and_recall_preserve_the_draft() {
        let mut app = app();
        app.editor.set("unsent".into());
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        app.handle(Event::Paste("fil".into()));
        assert!(screen(&mut app, 80, 24).contains("Attach file"));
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
        app.editor.set("/mod".into());
        app.key(KeyCode::Tab.into());
        assert_eq!(app.editor.text, "/models ");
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
        for input in ["/agents plan", "/status", "/help"] {
            app.editor.set(input.into());
            app.submit();
            wait_for_response(&mut app);
            if input == "/status" {
                assert!(app.log.entries.back().unwrap().text.contains("plan"));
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
    fn project_picker_isolates_sessions_and_drafts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        #[cfg(windows)]
        let root = std::path::absolute(dir.path())?;
        #[cfg(not(windows))]
        let root = dir.path().canonicalize()?;
        std::fs::create_dir(root.join("second project"))?;
        let mut app = App::new(Session::new(root.clone(), root.join("state")));
        app.action("/todo first project".into(), Effect::Output);
        wait_for_response(&mut app);
        app.editor.set("draft from first project".into());
        app.command("open", "");
        app.key(KeyCode::Enter.into());
        app.handle(Event::Paste("second project".into()));
        app.key(KeyCode::Enter.into());
        let session = app.idle.as_mut().unwrap();
        assert_eq!(session.root, root.join("second project"));
        assert!(app.editor.text.is_empty() && session.recent()?.is_empty());
        assert!(session.restore("~1").is_err());
        app.command("cd", "..");
        let session = app.idle.as_mut().unwrap();
        assert_eq!(session.root, root);
        assert_eq!(session.recent()?.len(), 1);
        session.restore("~1")?;
        Ok(())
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
        wait_for_response(&mut app);
        assert!(app.log.entries.is_empty());
        assert_eq!(app.session.mode, "plan");
    }
}
