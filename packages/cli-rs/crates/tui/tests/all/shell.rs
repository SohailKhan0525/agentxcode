use crate::support;

use std::sync::Arc;

use opencode_tui::{Deps, Route};
use opentui::prelude::*;
use opentui::testing::TestApp;

// Independent visual reference shared by the shell and plugin frame tests.
pub(super) const BANNER: [&str; 5] = [
    r"    _    ____ _____ _   _ _____  __  __ ____ ___  ____  _____",
    r"   / \  / ___| ____| \ | |_   _| \ \/ // ___/ _ \|  _ \| ____|",
    r"  / _ \| |  _|  _| |  \| | | |    \  /| |  | | | | | | |  _|",
    r" / ___ \ |_| | |___| |\  | | |    /  \| |__| |_| | |_| | |___",
    r"/_/   \_\____|_____|_| \_| |_|   /_/\_\\____\___/|____/|_____|",
];

#[test]
fn a_theme_change_keeps_a_pending_leader_and_the_focus() {
    let app = TestApp::new(80, 30);
    let tui = opencode_tui::mount(&app, support::deps(Arc::new(support::empty())));
    support::wait_for(&app, "____ _____ _   _");

    // The terminal reports a light background between the leader and its second key.
    app.press("ctrl+x");
    app.event(Event::ThemeMode(opentui::theme::ThemeMode::Light));
    app.press("l");
    assert!(tui.dialogs.is_open(), "the session list did not open:\n{}", app.text());
    support::wait_for(&app, "Search sessions");
    app.press("escape");
    assert!(!tui.dialogs.is_open());

    let prompt = tui.textarea.borrow().clone().unwrap();
    app.app().focus(&prompt);
    app.type_text("draft");
    support::wait_for(&app, "draft");
    app.event(Event::ThemeMode(opentui::theme::ThemeMode::Dark));
    app.type_text(" kept");
    support::wait_for(&app, "draft kept");
}

#[test]
fn the_system_theme_follows_the_terminal_palette_after_a_color_scheme_change() {
    use opentui::input::OscColor;
    let app = TestApp::with_options(80, 30, AppOptions { palette_size: 16, ..AppOptions::default() });
    let theme = opencode_local::cli_config::Theme { name: Some("system".into()), mode: None };
    let info = opencode_local::cli_config::Info { theme: Some(theme), ..Default::default() };
    let deps = Deps { config: support::config(info), route: Route::Home, ..support::deps(Arc::new(support::empty())) };
    let tui = opencode_tui::mount(&app, deps);
    support::wait_for(&app, "____ _____ _   _");
    let foreground = Color::rgb(0xe0, 0xd0, 0xc0);
    assert_ne!(tui.page().text.base, foreground);

    app.event(Event::ColorScheme);
    let colors = (0..16).map(|index| OscColor::Palette(index, Color::rgb(index * 16, 0x40, 0x80)));
    let rest = [
        OscColor::Foreground(foreground),
        OscColor::Background(Color::rgb(0x10, 0x10, 0x18)),
        OscColor::Cursor(Color::rgb(0xff, 0xff, 0xff)),
    ];
    for color in colors.chain(rest) {
        app.event(Event::Color(color));
    }
    assert_eq!(tui.page().text.base, foreground, "the system theme takes the new foreground");
    support::wait_for(&app, "____ _____ _   _");
}

#[test]
fn opening_banner_adapts_to_terminal_width_without_losing_the_draft() {
    let app = TestApp::new(90, 32);
    let tui = opencode_tui::mount(&app, support::deps(Arc::new(support::empty())));
    let left = "____ _____ _   _";
    let right = "____ ___  ____";
    support::wait_for(&app, left);
    assert!(app.text().lines().any(|row| row.contains(left) && row.contains(right)));
    let prompt = tui.textarea.borrow().clone().unwrap();
    app.app().focus(&prompt);
    app.type_text("draft");
    app.resize(38, 29);
    support::wait_for(&app, right);
    assert!(app.text().contains(left));
    assert!(!app.text().lines().any(|row| row.contains(left) && row.contains(right)));
    app.resize(38, 18);
    support::wait_for(&app, "AGENTXCODE");
    assert_eq!(prompt.text(), "draft");
}

#[test]
fn every_row_of_the_wordmark_is_centered_and_visible() {
    let app = TestApp::new(80, 28);
    let _tui = support::mount_empty(&app, support::still(), None);
    let desktop = BANNER.map(|line| format!("         {line}")).join("\n");
    let screen = support::wait_for(&app, "____ _____ _   _");
    let trim = |screen: &str| screen.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    assert!(trim(&screen).contains(&desktop), "{screen}");

    app.resize(40, 28);
    let screen = support::wait_for(&app, "____ ___  ____");
    let stacked = BANNER
        .map(|line| format!("    {}", line[..32].trim_end()))
        .into_iter()
        .chain(BANNER.map(|line| format!("     {}", &line[33..])))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(trim(&screen).contains(&stacked), "{screen}");
}
