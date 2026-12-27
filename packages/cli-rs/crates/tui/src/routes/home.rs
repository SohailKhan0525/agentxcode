//! Home route, prompt and footer.

use super::RouteView;

use crate::prelude::*;

use opencode_tui_ui::{motion, theme::tint};
use opentui::app::AnimationTick;

// Fixed ASCII advances avoid terminal-specific glyph widths. Each half also
// stands alone, centered on its own row of letters on a phone.
pub(crate) const LOGO_LEFT: [&str; 5] = [
    r"    _    ____ _____ _   _ ___ ",
    r"   / \  / ___| ____| \ | |_ _|",
    r"  / _ \| |  _|  _| |  \| || | ",
    r" / ___ \ |_| | |___| |\  || | ",
    r"/_/   \_\____|_____|_| \_||_| ",
];
pub(crate) const LOGO_RIGHT: [&str; 5] = [
    r"__  __ ____ ___  ____  _____ ",
    r"\ \/ // ___/ _ \|  _ \| ____|",
    r" \  /| |  | | | | | | |  _|  ",
    r" /  \| |__| |_| | |_| | |___ ",
    r"/_/\_\\____\___/|____/|_____|",
];

pub struct Home {
    root: View,
    logo: View,
    prompt: crate::prompt::editor::Prompt,
    /// A global form owns input while visible; the prompt must not take focus.
    forms: crate::features::home_forms::HomeForms,
    slot: Rc<RefCell<Rc<opencode_plugin::SlotMount>>>,
    footer: View,
}

impl Home {
    pub fn new(tui: &Tui) -> Self {
        let app = &tui.app;
        let theme = tui.page();
        let (width, height) = app.size();
        let logo = View::new(app).column().shrink(0.0);
        let animate = tui.startup.first_home() && motion::enabled(tui.config().info.animations);
        paint_logo(app, &logo, &theme, width, height, animate);
        let update = View::new(app).column().shrink(0.0);
        crate::features::update_notification::mount(tui, &update);
        let prompt = crate::prompt::editor::mount(tui, None);
        let composer = View::new(app)
            .column()
            .width(Length::percent(100.0))
            .max_width(75)
            .z_index(1000)
            .padding_edge(Edge::Top, 1)
            .shrink(0.0)
            .child(prompt.root());
        let spacer = || View::new(app).grow(1.0).min_height(0);
        let center = View::new(app)
            .column()
            .grow(1.0)
            .basis(Length::Auto)
            .align_items(Align::Center)
            .padding_x(padding(width))
            .child(&spacer())
            .child(&View::new(app).height(3).min_height(0).shrink(1.0))
            .child(&logo)
            .child(&View::new(app).height(1).shrink(0.0))
            .child(&update)
            .child(&composer)
            .child(&spacer());
        let footer = View::new(app).column().width(Length::percent(100.0)).shrink(0.0);
        let slot = Rc::new(RefCell::new(Rc::new(footer_slot(tui, &footer))));
        let root = View::new(app).column().grow(1.0).basis(Length::Auto).min_height(0).child(&center).child(&footer);
        let forms = crate::features::home_forms::mount(tui, &root);
        let size = std::cell::Cell::new((width, height));
        let (footer_slot, painted) = (slot.clone(), logo.clone());
        root.on_resize(bind!(tui, |tui, cx, _| {
            let (width, height) = cx.app().size();
            if size.replace((width, height)) == (width, height) {
                return;
            }
            center.padding_x(padding(width));
            paint_logo(&tui.app, &painted, &tui.page(), width, height, false);
            let slot = footer_slot.borrow().clone();
            crate::plugins::host::changed(&tui, &Changes::everything(&tui.data), |changed| slot.sync(&*tui, changed));
            tui.app.request_redraw();
        }));
        Self { root, logo, prompt, forms, slot, footer }
    }
}

fn footer_slot(tui: &Tui, footer: &View) -> opencode_plugin::SlotMount {
    crate::plugins::host::slot(tui, footer, opencode_plugin::slot::HOME_FOOTER, &Default::default())
}

impl RouteView for Home {
    fn root(&self) -> View {
        self.root.clone()
    }

    fn sync(&self, tui: &Tui, changes: &Changes) {
        crate::features::location::follow_default(tui);
        self.prompt.sync(tui, changes);
        let slot = self.slot.borrow().clone();
        crate::plugins::host::changed(tui, changes, |changed| slot.sync(tui, changed));
        // The last form closed: the prompt takes the keys back, after any open dialog.
        let closed = self.forms.sync(tui, changes);
        self.prompt.set_disabled(self.forms.active());
        if !closed {
            return;
        }
        if tui.dialogs.is_open() {
            tui.dialogs.refocus(self.prompt.textarea());
        } else {
            self.prompt.focus(tui);
        }
    }

    fn focus_target(&self) -> Option<AnyWidget> {
        (!self.forms.active()).then(|| self.prompt.textarea().as_any())
    }

    fn restyle(&self, tui: &Tui) -> bool {
        let (width, height) = tui.app.size();
        paint_logo(&tui.app, &self.logo, &tui.page(), width, height, false);
        crate::features::update_notification::restyle(tui);
        self.prompt.restyle(tui);
        self.forms.restyle();
        // The footer's plugin claims take the theme in place; one that cannot mounts again with the footer.
        if !self.slot.borrow().restyle(tui) {
            self.footer.clear();
            *self.slot.borrow_mut() = Rc::new(footer_slot(tui, &self.footer));
        }
        true
    }
}

fn padding(width: u16) -> u16 {
    if width < 44 { 1 } else { 2 }
}

const NAME: &str = "AGENTXCODE";
const LEFT: u32 = LOGO_LEFT[0].len() as u32;
const RIGHT: u32 = LOGO_RIGHT[0].len() as u32;
pub(crate) const FULL: u32 = LEFT + 1 + RIGHT;
const SWEEP: Duration = Duration::from_millis(720);

pub(crate) fn logo_width(width: u16, height: u16) -> u32 {
    let space = width.saturating_sub(2 * padding(width)) as u32;
    if height < 10 || space < NAME.len() as u32 {
        return 0;
    }
    if space >= FULL && height >= 16 {
        return FULL;
    }
    if space >= LEFT && height >= 21 {
        return LEFT;
    }
    NAME.len() as u32
}

// One clock subscription for the whole wordmark. It follows the widget's
// visibility and drops after a single highlight, with no idle redraws.
struct Sweep {
    elapsed: Cell<Duration>,
    tick: Cell<Option<AnimationTick>>,
}

struct Wordmark {
    ink: Color,
    accent: Color,
    stacked: bool,
    sweep: Rc<Sweep>,
}

impl Component for Wordmark {
    fn paint(&self, painter: &mut Painter<'_>) {
        let elapsed = self.sweep.elapsed.get();
        let moving = elapsed < SWEEP && motion::running();
        let front = motion::coast(elapsed.as_secs_f64() / SWEEP.as_secs_f64()) * (f64::from(FULL) + 24.0) - 8.0;
        let mut cells = [PaintCell::default(); LEFT as usize];
        for (right, art) in [(false, LOGO_LEFT), (true, LOGO_RIGHT)] {
            let offset = if right { LEFT + 1 } else { 0 };
            let (x, y) = if right && self.stacked { ((LEFT - RIGHT) / 2, 5) } else { (offset, 0) };
            for (row, line) in art.into_iter().enumerate() {
                let shade = if right { 0.65 } else { 0.05 } + 0.075 * row as f64;
                let base = tint(self.ink, self.accent, shade);
                let style = Style::new().bold();
                if !moving {
                    painter.text(x as i32, y + row as i32, line, style.fg(base));
                    continue;
                }
                // A small diagonal glint crosses both halves in reading order.
                // The lettering is visible from the first frame, even on slow links.
                for (i, byte) in line.bytes().enumerate() {
                    let position = f64::from(offset) + i as f64 + row as f64 * 0.8;
                    let strength = motion::intensity_at(position, front, 5.0, 12.0);
                    let target = if right { self.ink } else { self.accent };
                    cells[i] = PaintCell::new(char::from(byte), style.fg(tint(base, target, strength)));
                }
                painter.cells(x as i32, y + row as i32, line.len() as u32, &cells[..line.len()]);
            }
        }
    }
}

fn paint_logo(app: &App, logo: &View, theme: &Theme, width: u16, height: u16, animate: bool) {
    logo.clear();
    let size = logo_width(width, height);
    let accent = theme.accent().step(400);
    if size == 0 {
        return;
    }
    if size == NAME.len() as u32 {
        logo.add(
            &Text::new(app, Span::styled(NAME, Style::new().fg(tint(theme.text.base, accent, 0.7)).bold()))
                .selectable(false),
        );
        return;
    }
    let stacked = size == LEFT;
    let sweep = Rc::new(Sweep { elapsed: Cell::new(SWEEP), tick: Cell::new(None) });
    let wordmark = Custom::new(app, Wordmark { ink: theme.text.base, accent, stacked, sweep: sweep.clone() })
        .width(size)
        .height(if stacked { 10 } else { 5 })
        .shrink(0.0);
    if animate && motion::running() {
        sweep.elapsed.set(Duration::ZERO);
        let weak = Rc::downgrade(&sweep);
        sweep.tick.set(Some(wordmark.on_animation_tick(24.0, move |cx, tick| {
            let Some(sweep) = weak.upgrade() else { return };
            let next = if motion::running() { (sweep.elapsed.get() + tick.elapsed).min(SWEEP) } else { SWEEP };
            sweep.elapsed.set(next);
            if next == SWEEP {
                sweep.tick.take();
            }
            cx.request_redraw();
        })));
    }
    logo.add(&wordmark);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_fits_mobile_and_desktop() {
        for (art, width) in [(LOGO_LEFT, LEFT), (LOGO_RIGHT, RIGHT)] {
            for row in art {
                assert!(row.is_ascii());
                assert_eq!(row.len(), width as usize);
            }
        }
        assert_eq!(FULL, 60, "the banner must fit behind a standard dialog");
        assert_eq!(logo_width(64, 16), FULL);
        assert_eq!(logo_width(63, 21), LEFT);
        assert_eq!(logo_width(32, 21), LEFT);
        assert_eq!(logo_width(31, 21), NAME.len() as u32);
        assert_eq!(logo_width(95, 27), FULL);
        assert_eq!(logo_width(36, 24), LEFT);
        assert_eq!(logo_width(36, 19), NAME.len() as u32);
        assert_eq!(logo_width(80, 8), 0);
        assert_eq!(logo_width(11, 19), 0);
        for width in 0..=100 {
            assert!(logo_width(width, 26) <= u32::from(width.saturating_sub(2 * padding(width))));
        }
    }

    #[test]
    fn opening_highlight_finishes_and_respects_disabled_motion() {
        use opencode_tui_ui::theme::{ThemeMode, ThemeState, ThemeStateOptions};
        use opentui::testing::TestApp;
        for (enabled, mode) in [(true, ThemeMode::Dark), (false, ThemeMode::Light)] {
            let app = TestApp::new(80, 28);
            let theme = ThemeState::new(ThemeStateOptions {
                mode: None,
                name: None,
                terminal: None,
                fallback: mode,
                palette: None,
            });
            motion::set_running(&app, enabled);
            let logo = View::new(&app).column();
            app.root().add(&logo);
            paint_logo(&app, &logo, theme.theme(), 80, 28, enabled);
            let colors =
                || app.render().cells.iter().filter(|cell| cell.symbol == "_").map(|cell| cell.fg).collect::<Vec<_>>();
            let start = colors();
            assert_ne!(start.first(), start.last(), "both halves must have a distinct tone");
            app.idle(Duration::from_millis(300));
            let middle = colors();
            app.idle(Duration::from_millis(600));
            let end = colors();
            assert_eq!(middle != end, enabled);
            assert_eq!(app.idle(Duration::from_secs(2)).frames, 0, "the animation must not loop");
            assert_eq!(end, colors());
            motion::set_running(&app, true);
        }
    }
}
