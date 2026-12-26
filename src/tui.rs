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
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Byte ranges never split graphemes or include the line separator itself.
fn wrap(text: &str, width: usize) -> Vec<Range<usize>> {
    let mut lines = vec![];
    let (mut start, mut col) = (0, 0);
    for (i, glyph) in text.grapheme_indices(true) {
        if glyph == "\n" {
            lines.push(start..i);
            start = i + 1;
            col = 0;
        } else {
            let cells = glyph.width();
            if col > 0 && col + cells > width {
                lines.push(start..i);
                start = i;
                col = 0;
            }
            col += cells;
        }
    }
    lines.push(start..text.len());
    lines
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

    // Match the command parser, including multiple spaces and multiline paste.
    // Keep note values out of both visible drafts and command recall.
    fn memory(&self) -> Option<&str> {
        let (name, args) = split(self.text.trim_start().strip_prefix('/')?);
        (name == "memory").then_some(args)
    }

    fn display(&self, row: &Range<usize>) -> std::borrow::Cow<'_, str> {
        let visible = &self.text[row.clone()];
        if let Some(("set", args)) = self.memory().map(split) {
            let (_, value) = split(args);
            if !value.is_empty() {
                let offset = self.text.trim_end().len() - value.len();
                if row.end > offset {
                    let (label, secret) = visible.split_at(offset.saturating_sub(row.start));
                    return format!("{label}{}", "•".repeat(secret.width())).into();
                }
            }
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
        let mut rows = wrap(&self.text, width);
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
    Error,
}

struct Entry {
    role: Role,
    text: String,
    rows: Vec<Range<usize>>,
}

#[derive(Default)]
struct Log {
    entries: std::collections::VecDeque<Entry>,
    width: usize,
    bytes: usize,
    scroll: usize,
}

impl Log {
    fn push(&mut self, role: Role, text: &str) {
        self.entries.push_back(Entry {
            role,
            text: String::new(),
            rows: vec![],
        });
        self.append(text);
    }

    fn append(&mut self, text: &str) {
        let Some(last) = self.entries.back_mut() else {
            return;
        };
        let old_rows = last.rows.len();
        self.bytes -= last.text.len();
        last.text.push_str(&clean(text).replace('\t', "    "));
        if last.text.len() > MAX_LOG {
            let mut cut = last.text.len() - MAX_LOG / 2;
            while !last.text.is_char_boundary(cut) {
                cut += 1;
            }
            last.text.replace_range(..cut, "…\n");
            last.rows.clear();
        }
        self.bytes += last.text.len();
        // Reflow only the unfinished row, even on a long streaming response.
        let start = last.rows.pop().map_or(0, |r| r.start);
        last.rows.extend(
            wrap(&last.text[start..], self.width.max(1))
                .into_iter()
                .map(|r| start + r.start..start + r.end),
        );
        if self.scroll != 0 {
            self.scroll += last.rows.len().saturating_sub(old_rows);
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
                item.rows = wrap(&item.text, width);
            }
        }
        let count: usize = self.entries.iter().map(|item| item.rows.len() + 1).sum();
        let height = area.height as usize;
        self.scroll = self.scroll.min(count.saturating_sub(height));
        let mut skip = count.saturating_sub(height + self.scroll);
        let mut y = area.y;
        for item in &self.entries {
            if skip > item.rows.len() {
                skip -= item.rows.len() + 1;
                continue;
            }
            for range in &item.rows[skip..] {
                if y >= area.bottom() {
                    return;
                }
                let row = Rect::new(area.x, y, area.width, 1);
                let text = &item.text[range.clone()];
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
    Done(Box<Session>, Result<()>),
}

struct Work {
    rx: Receiver<Message>,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

struct App {
    session: Session,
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
        Self {
            session,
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
        let private = self.editor.memory().is_some();
        self.editor = Editor::default();
        self.palette_draft = None;
        self.log.scroll = 0;
        self.index = self.history.len();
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
                self.draft = Editor::default();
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
            .push(Role::User, if private { "/memory" } else { &input });
        self.log.push(Role::Answer, "");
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
        let mut session = self.session.clone();
        thread::spawn(move || {
            let result = session.run(
                &input,
                |chunk| {
                    if !quiet {
                        let _ = tx.send(Message::Part(chunk.to_owned()));
                    }
                },
                &cancel,
            );
            let _ = tx.send(Message::Done(Box::new(session), result));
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
                    self.session = *session;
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
    fn new(session: &Session, color: bool) -> Self {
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

fn logo(f: &mut Frame, area: Rect, p: Palette) {
    if area.height < 5 || area.width < 69 {
        f.render_widget(
            Line::from(vec![
                "agent".fg(p.muted),
                "x".fg(p.accent),
                "code".fg(p.text).bold(),
            ])
            .centered(),
            line(area, area.bottom() - 1),
        );
        return;
    }
    let left = [
        "                            ▄▄    ",
        "▄▄▄▄▄▄ ▄▄▄▄▄▄ ▄▄▄▄▄▄ ▄▄▄▄▄▄ ██▄▄▄▄",
        "▄▄▄▄██ ██  ██ ██▄▄██ ██  ██ ██    ",
        "██▄▄██ ▀▀▀▀██ ██▄▄▄▄ ██  ██ ██▄▄▄▄",
        "       ▀▀▀▀▀▀                     ",
    ];
    let x = ["      ", "██  ██", " ▀██▀ ", "██  ██", "      "];
    let right = [
        "                  ▄▄       ",
        "▄▄▄▄▄▄ ▄▄▄▄▄▄ ▄▄▄▄██ ▄▄▄▄▄▄",
        "██     ██  ██ ██  ██ ██▄▄██",
        "██▄▄▄▄ ██▄▄██ ██▄▄██ ██▄▄▄▄",
        "                           ",
    ];
    for i in 0..5 {
        let row = Line::from(vec![
            left[i].fg(p.muted),
            " ".into(),
            x[i].fg(p.accent),
            " ".into(),
            right[i].fg(p.text).bold(),
        ]);
        f.render_widget(row.centered(), line(area, area.y + i as u16));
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
            f.render_widget(
                format!("↑ {} rows   pgdn to return", self.log.scroll).fg(p.gold),
                area,
            );
            return;
        }
        if self.session.pending() && !menu {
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
        let logo_height = if width >= 69 && space >= 8 { 5 } else { 1 };
        let top = if home && choices.is_empty() {
            let available = space.saturating_sub(logo_height + 2);
            let gap = available.clamp(1, 2);
            let y = available / 2;
            if space >= logo_height + gap {
                logo(f, Rect::new(left, y, width, logo_height), p);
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
            let hint = if !home {
                "Ask a follow-up or type / for tools"
            } else if width < 48 {
                "Ask anything…"
            } else {
                "Ask anything…  \"How is this project structured?\""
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
        let model = clean(&self.session.model).replace(['\n', '\t'], " ");
        let meta = Line::from(vec![
            mode.fg(p.accent).bold(),
            "  ".into(),
            model.fg(p.text),
            "  local".fg(p.muted),
        ]);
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
            format!("agentxcode  v{VERSION}")
        } else {
            "agentxcode".to_owned()
        };
        let footer = Rect::new(pad, bottom, screen.width - 2 * pad, 1);
        f.render_widget(
            Line::from(label.as_str().fg(p.muted)).right_aligned(),
            footer,
        );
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
        if app.work.is_none() || event::poll(Duration::from_millis(50))? {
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
            frame.contains("agentxcode") && frame.contains("█") && frame.contains("Ask anything")
        );
        assert!(frame.contains("Code") && frame.contains("ctrl+p") && frame.contains("local"));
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

    #[test]
    fn mode_switch_round_trip_and_clear() {
        let mut app = app();
        app.session.mode = "code".to_owned();
        app.key(KeyCode::Tab.into());
        let until = Instant::now() + Duration::from_secs(3);
        while app.work.is_some() && Instant::now() < until {
            app.receive();
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(app.session.mode, "plan");
        app.log.push(Role::User, "draft");
        app.editor.set("/clear".into());
        app.key(KeyCode::Enter.into());
        assert!(app.log.entries.is_empty());
        assert_eq!(app.session.mode, "plan");
    }
}
