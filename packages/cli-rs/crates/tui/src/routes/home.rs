//! Home route, prompt and footer.

use super::RouteView;

use crate::prelude::*;

// Two five-letter halves keep the original two-tone layout, including on phones.
// Each row is one static run of ASCII, without allocating a span per cell.
pub(crate) const LOGO_LEFT: [&str; 5] = [
    " ###   #### ##### #   # #####",
    "#   # #     #     ##  #   #  ",
    "##### #  ## ####  # # #   #  ",
    "#   # #   # #     #  ##   #  ",
    "#   #  ###  ##### #   #   #  ",
];
pub(crate) const LOGO_RIGHT: [&str; 5] = [
    "#   #  ####  ###  ####  #####",
    " # #  #     #   # #   # #    ",
    "  #   #     #   # #   # #### ",
    " # #  #     #   # #   # #    ",
    "#   #  ####  ###  ####  #####",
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
        paint_logo(app, &logo, &theme, width, height);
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
            paint_logo(&tui.app, &painted, &tui.page(), width, height);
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
        paint_logo(&tui.app, &self.logo, &tui.page(), width, height);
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
const HALF: u32 = LOGO_LEFT[0].len() as u32;
const FULL: u32 = HALF * 2 + 1;

pub(crate) fn logo_width(width: u16, height: u16) -> u32 {
    let space = width.saturating_sub(2 * padding(width)) as u32;
    if height < 10 {
        return 0;
    }
    if space >= FULL && height >= 16 {
        return FULL;
    }
    if space >= HALF && height >= 21 {
        return HALF;
    }
    space.min(NAME.len() as u32)
}

pub(crate) fn paint_logo(app: &App, logo: &View, theme: &Theme, width: u16, height: u16) {
    logo.clear();
    let left = |text: &'static str| Text::new(app, text).fg(theme.text.muted).selectable(false);
    let right = |text: &'static str| {
        Text::new(app, Span::styled(text, Style::new().fg(theme.text.base).add(Attributes::BOLD))).selectable(false)
    };
    match logo_width(width, height) {
        0 => {}
        FULL => {
            for (a, b) in LOGO_LEFT.into_iter().zip(LOGO_RIGHT) {
                logo.add(&View::new(app).row().gap(1).child(&left(a)).child(&right(b)));
            }
        }
        HALF => {
            for line in LOGO_LEFT {
                logo.add(&left(line));
            }
            for line in LOGO_RIGHT {
                logo.add(&right(line));
            }
        }
        size => {
            logo.add(&right(&NAME[..size as usize]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_fits_mobile_and_desktop() {
        for row in LOGO_LEFT.into_iter().chain(LOGO_RIGHT) {
            assert!(row.is_ascii());
            assert_eq!(row.len(), HALF as usize);
        }
        assert_eq!(logo_width(95, 27), FULL);
        assert_eq!(logo_width(36, 24), HALF);
        assert_eq!(logo_width(36, 19), NAME.len() as u32);
        assert_eq!(logo_width(80, 8), 0);
        for width in 0..=100 {
            assert!(logo_width(width, 26) <= u32::from(width.saturating_sub(2 * padding(width))));
        }
    }
}
