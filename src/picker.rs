//! Native select dialog, adapted from OpenCode's dialog and dialog-select.
//! The picker owns only the current draft, never the prompt history.
use super::{Editor, Palette, fill, line};
use crate::{clean, providers};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    prelude::*,
    widgets::{Block, Clear},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Connect,
    Models,
    Agents,
    Sessions,
    Themes,
    Actions,
    Key,
    ModelId,
    LocalUrl,
    Text,
    Files,
    Confirm,
}

impl Kind {
    fn field(self) -> bool {
        matches!(
            self,
            Self::Key | Self::LocalUrl | Self::ModelId | Self::Text
        )
    }

    fn secret(self, text: &str) -> bool {
        if self == Self::Key {
            return false;
        }
        // Check token boundaries in plain text too, including a key pasted
        // after a label. A title or search can legitimately contain '?'.
        if (matches!(self, Self::ModelId | Self::LocalUrl) || text.contains("://"))
            && providers::looks_like_key(text)
        {
            return true;
        }
        text.split([' ', '\'', '"', '=', '?', '#', ',', ';', '(', '['])
            .any(providers::looks_like_key)
    }
}

pub(super) struct Item {
    pub label: String,
    pub detail: String,
    pub value: String,
}

fn single_line(text: String) -> String {
    if text.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        text
    } else {
        clean(&text).replace(['\n', '\t'], " ")
    }
}

impl Item {
    pub fn new(
        label: impl Into<String>,
        detail: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        Self {
            label: single_line(label.into()),
            detail: single_line(detail.into()),
            value: value.into(),
        }
    }
}

pub(super) enum Outcome {
    Stay,
    Cancel,
    Submit(String),
}

#[derive(Default)]
struct View {
    dialog: Rect,
    close: Rect,
    rows: Rect,
    skip: usize,
}

pub(super) struct Picker {
    pub kind: Kind,
    title: String,
    items: Vec<Item>,
    // Sort the small index, leaving the original order and payloads intact.
    hits: Vec<(usize, usize)>,
    selected: usize,
    input: Editor,
    // Keep the field locked through the remainder of a paste from a terminal
    // that sends each character individually.
    blocked: bool,
    view: View,
    pressed: Option<usize>,
}

// Rank literal matches ahead of ordered abbreviations, with a smaller
// penalty for tightly grouped characters. Search the visible columns only.
fn score(text: &str, word: &str) -> Option<usize> {
    if text == word {
        return Some(0);
    }
    if let Some(i) = text.find(word) {
        return Some(if i == 0 { 1 } else { 2 + i.min(64) });
    }
    let mut rest = text;
    let mut gaps = 0;
    for letter in word.chars() {
        let gap = rest.find(letter)?;
        gaps += gap;
        rest = &rest[gap + letter.len_utf8()..];
    }
    Some(100 + gaps)
}

impl Picker {
    pub fn new(kind: Kind, title: impl Into<String>, items: Vec<Item>) -> Self {
        let mut picker = Self {
            kind,
            title: single_line(title.into()),
            items,
            hits: vec![],
            selected: 0,
            input: Editor::default(),
            blocked: false,
            view: View::default(),
            pressed: None,
        };
        picker.filter();
        picker
    }

    fn filter(&mut self) {
        self.pressed = None;
        self.selected = 0;
        self.view.skip = 0;
        self.hits.clear();
        if self.blocked || self.kind.secret(&self.input.text) {
            self.blocked = true;
            self.input = Editor::default();
            return;
        }
        if self.kind.field() {
            return;
        }
        let query = self.input.text.trim().to_lowercase();
        if query.is_empty() {
            self.hits.extend((0..self.items.len()).map(|i| (0, i)));
            return;
        }
        for (i, item) in self.items.iter().enumerate() {
            let label = item.label.to_lowercase();
            let detail = item.detail.to_lowercase();
            let rank = query.split_whitespace().try_fold(0, |rank, word| {
                let name = score(&label, word);
                let other = score(&detail, word).map(|n| n + 8);
                name.into_iter().chain(other).min().map(|n| rank + n)
            });
            if let Some(rank) = rank {
                self.hits.push((rank, i));
            }
        }
        self.hits.sort_unstable();
    }

    pub fn set_query(&mut self, text: &str) {
        if matches!(self.kind, Kind::Key | Kind::Confirm) {
            return;
        }
        self.input = Editor::default();
        self.blocked = false;
        self.paste(text);
    }

    pub fn paste(&mut self, text: &str) {
        if self.kind == Kind::Confirm || self.blocked {
            return;
        }
        let key = self.kind == Kind::Key;
        let limit = if key { 4096 } else { 1024 };
        if text.len() > limit - self.input.text.len()
            || text.chars().any(char::is_control)
            || (key && !text.bytes().all(|b| b.is_ascii_graphic()))
            || (!key && clean(text) != text)
        {
            self.input.rejected = true;
            return;
        }
        if self.kind.secret(text) {
            self.blocked = true;
        } else {
            self.input.insert(text);
        }
        self.filter();
    }

    fn cancel(&mut self) -> Outcome {
        self.input = Editor::default();
        Outcome::Cancel
    }

    // Build can propose a new file. A line suffix can also make an existing
    // file disappear from the search results. The caller validates the path.
    pub(super) fn typed_path(&self) -> Option<&str> {
        let path = self.input.text.trim();
        (self.kind == Kind::Files
            && self.hits.is_empty()
            && !path.is_empty()
            && !self.blocked
            && !self.input.rejected)
            .then_some(path)
    }

    fn submit(&mut self) -> Outcome {
        if self.input.rejected || self.blocked {
            return Outcome::Stay;
        }
        if self.kind.field() {
            if self.input.text.trim().is_empty() {
                return Outcome::Stay;
            }
            if self.kind == Kind::Key && providers::validate_key(&self.input.text).is_err() {
                self.input.rejected = true;
                return Outcome::Stay;
            }
            return Outcome::Submit(std::mem::take(&mut self.input).text);
        }
        if let Some(path) = self.typed_path() {
            return Outcome::Submit(path.to_owned());
        }
        match self.hits.get(self.selected) {
            Some(&(_, i)) => Outcome::Submit(self.items[i].value.clone()),
            None => Outcome::Stay,
        }
    }

    fn step(&mut self, dir: isize) {
        if !self.hits.is_empty() {
            self.selected =
                (self.selected as isize + dir).rem_euclid(self.hits.len() as isize) as usize;
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Outcome {
        use KeyCode::*;
        if key.kind == KeyEventKind::Release {
            return Outcome::Stay;
        }
        self.pressed = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.view.rows.height.max(1) as usize;
        let last = self.hits.len().saturating_sub(1);
        let confirm = self.kind == Kind::Confirm;
        let input = &mut self.input;
        match key.code {
            Esc => return self.cancel(),
            Char('c') if ctrl => return self.cancel(),
            Char('p') if ctrl && self.kind == Kind::Actions => return self.cancel(),
            Enter if key.kind == KeyEventKind::Press => return self.submit(),
            Up | BackTab => self.step(-1),
            Down | Tab => self.step(1),
            Char('p' | 'k') if ctrl => self.step(-1),
            Char('n' | 'j') if ctrl => self.step(1),
            PageUp => self.selected = self.selected.saturating_sub(page),
            PageDown => self.selected = (self.selected + page).min(last),
            Home if !self.kind.field() => self.selected = 0,
            End if !self.kind.field() => self.selected = last,
            Left if confirm => self.step(-1),
            Right if confirm => self.step(1),
            _ if confirm => {}
            Home => input.cursor = 0,
            End => input.cursor = input.text.len(),
            Char('a') if ctrl => input.cursor = 0,
            Char('e') if ctrl => input.cursor = input.text.len(),
            Left => input.cursor = input.previous(),
            Right => input.cursor = input.next(),
            Char('u') if ctrl => {
                *input = Editor::default();
                self.blocked = false;
                self.filter();
            }
            Backspace | Delete => {
                input.rejected = false;
                let (a, b) = if key.code == Backspace {
                    (input.previous(), input.cursor)
                } else {
                    (input.cursor, input.next())
                };
                input.text.drain(a..b);
                input.cursor = a;
                self.filter();
            }
            Char(c)
                if !ctrl
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::ALT | KeyModifiers::SUPER) =>
            {
                self.paste(c.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
        Outcome::Stay
    }

    pub fn mouse(&mut self, event: MouseEvent) -> Outcome {
        use MouseEventKind::*;
        let pos = Position::new(event.column, event.row);
        let index = self
            .view
            .rows
            .contains(pos)
            .then(|| self.view.skip + usize::from(pos.y - self.view.rows.y))
            .filter(|&index| index < self.hits.len());
        match event.kind {
            Down(MouseButton::Left) => {
                if self.view.close.contains(pos) || !self.view.dialog.contains(pos) {
                    return self.cancel();
                }
                self.pressed = index;
                if let Some(i) = index {
                    self.selected = i;
                }
            }
            Up(MouseButton::Left) => {
                if self
                    .pressed
                    .take()
                    .is_some_and(|i| Some(i) == index && i == self.selected)
                {
                    return self.submit();
                }
            }
            Moved if self.kind != Kind::Confirm => {
                if let Some(i) = index {
                    self.selected = i;
                }
            }
            ScrollDown => {
                self.selected = (self.selected + 1).min(self.hits.len().saturating_sub(1))
            }
            ScrollUp => self.selected = self.selected.saturating_sub(1),
            _ => {}
        }
        Outcome::Stay
    }

    pub fn draw(&mut self, f: &mut Frame, p: Palette) {
        let screen = f.area();
        if screen.width < 8 || screen.height < 4 {
            self.view = View::default();
            f.render_widget(Clear, screen);
            f.render_widget("Resize".fg(p.muted), screen);
            return;
        }
        let field = self.kind.field();
        let confirm = self.kind == Kind::Confirm;
        let airy = u16::from(screen.height >= 15);
        let width = screen.width.saturating_sub(2).min(60);
        let inset = if width >= 42 { 4 } else { 1 };
        let header = 1 + airy * 2 + u16::from(!confirm) * (1 + airy);
        let footer = 1 + airy * 2;
        // OpenCode caps the list at half the terminal height minus six.
        // Keep a few useful rows on phones with a software keyboard open.
        let available = screen
            .height
            .saturating_sub(header + footer + screen.height / 4);
        let max_rows = (screen.height / 2)
            .saturating_sub(6)
            .max(4)
            .min(available.max(1));
        let rows = if field {
            0
        } else {
            self.hits.len().clamp(1, max_rows as usize) as u16
        };
        let height = header + rows + footer;
        let area = Rect::new(
            screen.left() + (screen.width - width) / 2,
            screen.top() + (screen.height / 4).min(screen.height - height),
            width,
            height,
        );
        f.buffer_mut().set_style(screen, Style::new().dim());
        f.render_widget(Clear, area);
        fill(f, area, p.panel);
        let inner = Rect::new(area.left() + inset, area.top(), width - 2 * inset, height);
        let mut title = line(inner, area.top() + airy);
        let mut close = Rect::default();
        if title.width > 10 {
            close = Rect::new(title.right() - 3, title.y, 3, 1);
            title.width -= 4;
            f.render_widget("esc".fg(p.muted), close);
        }
        f.render_widget(self.title.as_str().fg(p.text).bold(), title);
        if !confirm {
            self.draw_input(f, line(inner, title.y + airy + 1), p);
        }
        let skip = self
            .selected
            .saturating_sub(rows.saturating_sub(1) as usize)
            .max(self.view.skip.min(self.selected))
            .min(self.hits.len().saturating_sub(rows as usize));
        let list = Rect::new(area.left() + 1, area.top() + header, width - 2, rows);
        self.view = View {
            dialog: area,
            close,
            rows: list,
            skip,
        };
        if !field {
            if self.hits.is_empty() {
                let msg = if self.kind == Kind::Files {
                    "No matching files"
                } else if self.items.is_empty() {
                    "No items available"
                } else {
                    "No results found"
                };
                f.render_widget(msg.fg(p.muted), line(inner, list.top()));
            }
            for (i, &(_, index)) in self.hits.iter().enumerate().skip(skip).take(rows as usize) {
                let y = list.top() + (i - skip) as u16;
                let active = self.selected == i;
                let style = if !active {
                    Style::new().fg(p.text)
                } else if p.accent == Color::Reset {
                    Style::new().reversed()
                } else {
                    Style::new().bg(p.accent).fg(p.base)
                };
                if active {
                    f.render_widget(Block::new().style(style), line(list, y));
                    if confirm {
                        f.set_cursor_position((inner.left(), y));
                    }
                }
                let item = &self.items[index];
                let row = line(inner, y);
                let available = usize::from(row.width);
                let spare = available.saturating_sub(item.label.width() + 1);
                let detail = item.detail.width().min(spare.max(available / 3)) as u16;
                let used = if row.width >= 18 && detail > 0 {
                    detail + 1
                } else {
                    0
                };
                let label = Rect::new(row.x, y, row.width - used, 1);
                let name = shorten(&item.label, label.width as usize);
                f.render_widget(
                    Span::styled(name, if active { style.bold() } else { style }),
                    label,
                );
                if used > 0 {
                    let right = Rect::new(row.right() - detail, y, detail, 1);
                    let text = shorten(&item.detail, detail as usize);
                    let secondary = if active { style } else { style.fg(p.muted) };
                    f.render_widget(Line::styled(text, secondary).right_aligned(), right);
                }
            }
        }
        let foot = line(inner, area.bottom() - 1 - airy);
        if self.blocked {
            f.render_widget("Key blocked · ctrl+u clear".fg(p.red), foot);
        } else if self.input.rejected {
            let hint = if self.kind == Kind::Key {
                "Invalid key · ctrl+u clear"
            } else {
                "Invalid input · ctrl+u clear"
            };
            f.render_widget(hint.fg(p.red), foot);
        } else if self.typed_path().is_some() {
            f.render_widget("enter use typed path".fg(p.text), foot);
        } else if field {
            let hint = self
                .items
                .first()
                .map(|item| item.detail.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(match self.kind {
                    Kind::Key => "Session only · enter to connect",
                    Kind::LocalUrl => "Local server · enter to connect",
                    Kind::Text => "Enter to submit",
                    _ => "Exact ID · enter to select",
                });
            f.render_widget(hint.fg(p.muted), foot);
        } else {
            let count = format!(
                "{}/{}",
                self.selected + usize::from(!self.hits.is_empty()),
                self.hits.len()
            );
            let room = usize::from(foot.width).saturating_sub(count.width() + 1);
            let hint = if room >= 27 {
                "↑↓ navigate    enter select"
            } else if room >= 9 {
                "↑↓  enter"
            } else {
                ""
            };
            f.render_widget(hint.fg(p.muted), foot);
            f.render_widget(Line::from(count.fg(p.muted)).right_aligned(), foot);
        }
    }

    fn draw_input(&self, f: &mut Frame, row: Rect, p: Palette) {
        let input = &self.input;
        let width = usize::from(row.width) - 1;
        let x = if input.text.is_empty() {
            let placeholder = match self.kind {
                Kind::Key => "Paste API key",
                Kind::LocalUrl => "http://127.0.0.1:11434/v1",
                Kind::ModelId => "Model ID",
                Kind::Text => "Type here",
                Kind::Models => "Search models",
                Kind::Connect => "Search providers",
                Kind::Files => "Search files or type a path",
                _ => "Search",
            };
            f.render_widget(placeholder.fg(p.muted), row);
            0
        } else if self.kind == Kind::Key {
            let dots = "•".repeat(input.text.len().min(usize::from(row.width)));
            f.render_widget(dots.fg(p.text), row);
            input.cursor.min(width)
        } else {
            // Scroll just far enough to keep the caret visible, on a grapheme boundary.
            let mut start = input.cursor;
            let mut col = 0;
            for (i, glyph) in input.text[..input.cursor].grapheme_indices(true).rev() {
                if col + glyph.width() > width {
                    break;
                }
                start = i;
                col += glyph.width();
            }
            f.render_widget(input.text[start..].fg(p.text), row);
            col
        };
        f.set_cursor_position((row.x + x as u16, row.y));
    }
}

// Model IDs and paths often differ only in their final segment.
fn shorten(text: &str, width: usize) -> std::borrow::Cow<'_, str> {
    if text.width() <= width {
        return text.into();
    }
    let mut start = 0;
    let mut left = width / 2;
    for (i, glyph) in text.grapheme_indices(true) {
        if glyph.width() > left {
            break;
        }
        start = i + glyph.len();
        left -= glyph.width();
    }
    let mut end = text.len();
    let mut right = width.saturating_sub(1 + width / 2);
    for (i, glyph) in text.grapheme_indices(true).rev() {
        if glyph.width() > right {
            break;
        }
        end = i;
        right -= glyph.width();
    }
    format!("{}…{}", &text[..start], &text[end..]).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn draw(picker: &mut Picker, width: u16, height: u16) -> String {
        let p = Palette {
            base: Color::Black,
            panel: Color::DarkGray,
            text: Color::White,
            muted: Color::Gray,
            accent: Color::Cyan,
            green: Color::Green,
            red: Color::Red,
            gold: Color::Yellow,
        };
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| picker.draw(f, p)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn search_title_and_provider_never_matches_an_opaque_action() {
        let mut dialog = Picker::new(
            Kind::Models,
            "Select model",
            vec![
                Item::new("Small 2", "Local", "local-a"),
                Item::new("Small 2", "Example", "remote-b"),
                Item::new("Small 1", "Example", "remote-c"),
            ],
        );
        dialog.set_query("EXAM sm2");
        assert_eq!(dialog.hits.len(), 1);
        assert!(matches!(dialog.key(key(KeyCode::Enter)), Outcome::Submit(s) if s=="remote-b"));
        dialog.set_query("remote-c");
        assert!(draw(&mut dialog, 80, 24).contains("No results found"));
        dialog.key(key(KeyCode::Down));
        assert!(matches!(dialog.key(key(KeyCode::Enter)), Outcome::Stay));
    }

    #[test]
    fn files_accept_manual_paths_and_ranges_without_overriding_hits() {
        let mut dialog = Picker::new(
            Kind::Files,
            "Select file",
            vec![Item::new("src/main.rs", "", "src/main.rs")],
        );
        dialog.set_query("mai");
        assert!(
            matches!(dialog.key(key(KeyCode::Enter)), Outcome::Submit(s) if s == "src/main.rs")
        );
        dialog.set_query(" src/main.rs#3-7 ");
        assert!(draw(&mut dialog, 36, 19).contains("enter use typed path"));
        assert!(
            matches!(dialog.key(key(KeyCode::Enter)), Outcome::Submit(s) if s == "src/main.rs#3-7")
        );

        let mut empty = Picker::new(Kind::Files, "Select file", vec![]);
        empty.set_query("   ");
        assert!(matches!(empty.key(key(KeyCode::Enter)), Outcome::Stay));
        empty.set_query(" new file.rs ");
        assert!(matches!(empty.key(key(KeyCode::Enter)), Outcome::Submit(s) if s == "new file.rs"));
        empty.paste("\n/quit");
        assert!(matches!(empty.key(key(KeyCode::Enter)), Outcome::Stay));
    }

    #[test]
    fn text_takes_a_note_and_spaces_and_rejects_controls() {
        let mut dialog = Picker::new(
            Kind::Text,
            "Rename",
            vec![Item::new("", "Session title", "")],
        );
        dialog.set_query("What changed?");
        let frame = draw(&mut dialog, 55, 16);
        assert!(frame.contains("What changed?") && frame.contains("Session title"));
        assert!(matches!(dialog.key(key(KeyCode::Enter)),Outcome::Submit(s) if s=="What changed?"));
        dialog.paste("invalid\nname");
        assert!(matches!(dialog.key(key(KeyCode::Enter)), Outcome::Stay));
    }

    #[test]
    fn a_key_in_the_wrong_dialog_is_rejected_even_as_separate_keystrokes() {
        for kind in [
            Kind::Models,
            Kind::Connect,
            Kind::Actions,
            Kind::Text,
            Kind::LocalUrl,
            Kind::ModelId,
        ] {
            let mut dialog =
                Picker::new(kind, "Choose", vec![Item::new("example", "", "ordinary")]);
            dialog.paste("prior");
            dialog.paste("sk-FAKE_KEY");
            assert!(dialog.input.text.is_empty());
            let frame = draw(&mut dialog, 55, 16);
            assert!(frame.contains("Key blocked") && !frame.contains("FAKE_KEY"));
            assert!(matches!(dialog.key(key(KeyCode::Enter)), Outcome::Stay));
            dialog.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
            for c in "test sk-FAKE_KEY".chars() {
                dialog.key(key(KeyCode::Char(c)));
            }
            assert!(dialog.input.text.is_empty());
            assert!(!draw(&mut dialog, 48, 14).contains("FAKE_KEY"));
            assert!(matches!(dialog.key(key(KeyCode::Enter)), Outcome::Stay));
            dialog.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
            dialog.paste("example");
            assert!(matches!(
                dialog.key(key(KeyCode::Enter)),
                Outcome::Submit(_)
            ));
        }
    }

    #[test]
    fn secrets_stay_masked_and_malformed_pastes_cannot_submit() {
        let mut dialog = Picker::new(Kind::Key, "Provider key", vec![]);
        dialog.set_query("ignored");
        assert!(dialog.input.text.is_empty());
        dialog.paste("fake-token");
        for (w, h) in [(80, 24), (32, 12), (14, 8)] {
            let frame = draw(&mut dialog, w, h);
            assert!(frame.contains("••") && !frame.contains("fake") && !frame.contains("token"));
        }
        dialog.paste("\n/quit");
        assert!(matches!(dialog.key(key(KeyCode::Enter)), Outcome::Stay));
        dialog.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        dialog.paste("new-token");
        assert!(matches!(dialog.key(key(KeyCode::Enter)),Outcome::Submit(s) if s=="new-token"));
        assert!(dialog.input.text.is_empty());
        dialog.paste("bad\tpaste");
        assert!(dialog.input.text.is_empty());
        dialog.paste("abc");
        assert!(matches!(dialog.key(key(KeyCode::Esc)), Outcome::Cancel));
        assert!(dialog.input.text.is_empty());
    }

    #[test]
    fn compact_layout_keeps_the_selected_row_visible_after_resize() {
        let mut dialog = Picker::new(
            Kind::Models,
            "Select model",
            (0..200)
                .map(|n| Item::new(format!("coder-{n}"), "local", n.to_string()))
                .collect(),
        );
        dialog.key(key(KeyCode::Up));
        for (w, h) in [(95, 30), (27, 9), (22, 15), (48, 7)] {
            assert!(draw(&mut dialog, w, h).contains("coder-199"));
        }
        dialog.key(key(KeyCode::Down));
        assert!(matches!(dialog.key(key(KeyCode::Enter)),Outcome::Submit(s) if s=="0"));
        for (w, h) in [(9, 4), (8, 5), (4, 2), (16, 6)] {
            draw(&mut dialog, w, h);
        }
        assert_eq!(shorten("文件名.txt", 6), "文…xt");
    }

    #[test]
    fn confirmation_requires_a_deliberate_choice() {
        let mut dialog = Picker::new(
            Kind::Confirm,
            "Apply changes?",
            vec![Item::new("Cancel", "", "no"), Item::new("Save", "", "yes")],
        );
        draw(&mut dialog, 48, 14);
        let mouse = |kind| MouseEvent {
            kind,
            column: dialog.view.rows.x + 1,
            row: dialog.view.rows.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        let hover = mouse(MouseEventKind::Moved);
        let up = mouse(MouseEventKind::Up(MouseButton::Left));
        let down = mouse(MouseEventKind::Down(MouseButton::Left));
        dialog.paste("Save");
        dialog.mouse(hover);
        assert!(matches!(dialog.key(key(KeyCode::Enter)), Outcome::Submit(s) if s=="no"));
        assert!(matches!(dialog.mouse(up), Outcome::Stay));
        dialog.mouse(down);
        assert!(matches!(dialog.mouse(up),Outcome::Submit(s) if s=="yes"));
    }
}
