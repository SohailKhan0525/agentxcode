//! Resolve the initial route, model, agent, and prompt. An unknown `--session` ID becomes the ID of the first session
//! created from home.

use indexmap::IndexMap;
use opencode_api::generated::{SessionForkInput, SessionInfo, SessionListInput, SessionListInputOrder};
use opencode_local::model_pref::Model;
use opencode_tui_ui::motion::Spinner;

use crate::prelude::*;

#[derive(Clone, Debug)]
pub struct Args {
    pub version: String,
    pub prompt: Option<String>,
    /// `--session` names a session the server does not know: the first new session takes this ID.
    pub new_session_id: Option<SessionID>,
    pub session: Option<SessionID>,
    pub fork: bool,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub local: bool,
    /// `--standalone`.
    pub standalone: bool,
    /// The directory the client started in; none when it is not UTF-8.
    pub cwd: Option<String>,
    pub managed: bool,
    pub server_executable: Option<std::path::PathBuf>,
    pub auto: bool,
    pub environment: Option<IndexMap<String, String>>,
    /// `--no-plugins`: no external plugin loads, of any carrier; the built-ins do.
    pub no_plugins: bool,
    /// `OPENCODE_FLAGS` when the client started, which decides feature flags above any setting.
    pub flags: Option<String>,
    /// An explicit `--server` other than the registered service: tabs and terminal selections are stored apart
    /// (`server.storageKey`).
    pub storage_key: Option<String>,
    /// `skipInitialLoading` (`OPENCODE_FAST_BOOT`): no loading indicator shows while `--continue` or `--fork` resolves.
    pub skip_initial_loading: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            version: "local".to_owned(),
            prompt: None,
            new_session_id: None,
            session: None,
            fork: false,
            agent: None,
            model: None,
            local: false,
            standalone: false,
            cwd: None,
            managed: false,
            server_executable: None,
            auto: false,
            environment: None,
            no_plugins: false,
            flags: None,
            storage_key: None,
            skip_initial_loading: false,
        }
    }
}

pub struct Startup {
    pub args: Args,
    /// Remounts (for example, after enabling a plugin) should stay still.
    home_seen: Cell<bool>,
    new_session_id: RefCell<Option<SessionID>>,
    prompt: RefCell<Option<Target>>,
    /// `resolving`: `--continue` or `--fork` has not found the session to open yet.
    resolving: Cell<bool>,
    /// `StartupLoading`: its view, panel and spinner while it shows, since when, and the timer that shows or hides it.
    loading: RefCell<Option<(View, View, Spinner)>>,
    shown: Cell<Option<std::time::Instant>>,
    timer: Cell<Option<TimerId>>,
}

/// Destination for `--prompt`: home or the session selected at startup.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Home,
    Session(SessionID),
    Pending,
    /// `--continue` or `--fork` found nothing to open: home shows the text unsent (`route.prompt`).
    Draft,
}

impl Startup {
    pub fn new(args: Args) -> Self {
        Self {
            home_seen: Cell::new(false),
            new_session_id: RefCell::new(args.new_session_id.clone()),
            prompt: RefCell::new(None),
            resolving: Cell::new(false),
            loading: RefCell::new(None),
            shown: Cell::new(None),
            timer: Cell::new(None),
            args,
        }
    }

    pub(crate) fn first_home(&self) -> bool {
        !self.home_seen.replace(true)
    }

    /// Whether `--continue`, or `--fork` of a `--session`, waits for the session it opens before any route mounts.
    pub(crate) fn resolve(&self, continue_: bool) -> bool {
        let resolving = continue_ || (self.args.fork && self.args.session.is_some());
        self.resolving.set(resolving);
        resolving
    }

    /// No route mounts, and no tab shows, until `--continue` or `--fork` has found its session.
    pub fn resolving(&self) -> bool {
        self.resolving.get()
    }

    /// Picks the prompt `--prompt` goes to, before the first route mounts.
    pub fn aim(&self, route: &Route, continue_: bool) {
        if self.args.prompt.is_none() {
            return;
        }
        let forked = self.args.fork && self.args.session.is_some();
        *self.prompt.borrow_mut() = match route {
            _ if continue_ || forked => Some(Target::Pending),
            Route::Home => Some(Target::Home),
            Route::Session { id } => Some(Target::Session(id.clone())),
            Route::Plugin { .. } => None,
        };
    }

    /// The startup prompt, once, for the prompt of `session` (`None` on home), and whether to submit it.
    pub fn take_prompt(&self, session: Option<&SessionID>) -> Option<(String, bool)> {
        let mut target = self.prompt.borrow_mut();
        let submit = match (target.as_ref()?, session) {
            (Target::Home, None) => true,
            (Target::Draft, None) => false,
            (Target::Session(id), Some(session)) if id == session => true,
            _ => return None,
        };
        *target = None;
        Some((self.args.prompt.clone()?, submit))
    }

    /// `--continue` or `--fork` resolved to `route`, so the pending startup prompt goes there. Whether one was pending.
    fn arrive(&self, route: &Route) -> bool {
        let mut target = self.prompt.borrow_mut();
        if *target != Some(Target::Pending) {
            return false;
        }
        *target = Some(match route {
            Route::Session { id } => Target::Session(id.clone()),
            _ => Target::Draft,
        });
        true
    }

    /// `takeNewSessionID`: the first new session created from home takes this ID; later ones mint their own.
    pub fn take_new_session_id(&self) -> Option<SessionID> {
        self.new_session_id.borrow_mut().take()
    }

    /// `restoreNewSessionID`: gives the ID back when creating the session failed.
    pub fn restore_new_session_id(&self, id: SessionID) {
        self.new_session_id.borrow_mut().get_or_insert(id);
    }

    /// Accept the same model references as `run` and `mini`.
    pub fn model(&self) -> Option<opencode_api::generated::ModelRef> {
        opencode_store::target::parse_model(self.args.model.as_deref()).ok().flatten()
    }

    /// A stale catalog or resumed session must never redirect an automatic prompt to a different choice.
    pub(crate) fn selection_matches(&self, selection: Option<&crate::local::Selection>) -> bool {
        if self.args.model.is_none() {
            return true;
        }
        let (Some(requested), Some(selection)) = (self.model(), selection) else { return false };
        selection.model.provider_id == requested.provider_id.0
            && selection.model.model_id == requested.id
            && requested.variant.as_deref().is_none_or(|id| selection.variant.as_deref().unwrap_or("default") == id)
    }
}

/// Decode the initial route from `OPENCODE_ROUTE`, ignoring invalid values.
pub fn env_route(value: &str) -> Option<Route> {
    let value: serde_json::Value =
        serde_json::from_str(value).inspect_err(|error| log::warn!("OPENCODE_ROUTE is not JSON: {error}")).ok()?;
    let text = |key: &str| value.get(key)?.as_str().map(str::to_owned);
    match value.get("type")?.as_str()? {
        "home" => Some(Route::Home),
        "session" => Some(Route::Session { id: SessionID(text("sessionID")?) }),
        "plugin" => Some(Route::Plugin { id: text("id")?, name: text("name")? }),
        _ => None,
    }
}

/// Apply startup arguments after the first route mounts.
pub fn run(tui: &Tui, continue_: bool) {
    let requested = tui.startup.model();
    if let Some(model) = tui.startup.args.model.as_deref()
        && requested.is_none()
    {
        tui.toasts.show(
            ToastOptions::new(Variant::Warning, format!("Invalid model format: {model}"))
                .duration(Duration::from_millis(3000)),
        );
    }
    crate::dialogs::model::startup(
        &tui.local,
        tui.startup.args.agent.clone(),
        requested.as_ref().map(|model| Model::new(&model.provider_id.0, &model.id)),
        requested.and_then(|model| model.variant),
    );
    if tui.startup.resolving() && !tui.startup.args.skip_initial_loading {
        let timer = tui.app.set_timeout(
            LOADING_WAIT,
            bind!(tui, |tui, cx| {
                tui.startup.timer.set(None);
                tui.startup.shown.set(Some(cx.app().now()));
                show_loading(&tui);
            }),
        );
        tui.startup.timer.set(Some(timer));
    }
    if continue_ {
        continue_latest(tui, tui.startup.args.fork);
        return;
    }
    if let Some(id) = tui.startup.args.session.clone().filter(|_| tui.startup.args.fork) {
        fork(tui, id);
    }
}

fn continue_latest(tui: &Tui, fork_it: bool) {
    let client = tui.data.client().clone();
    let input = SessionListInput {
        limit: Some(1),
        order: Some(SessionListInputOrder::Desc),
        parent_id: Some(None),
        archived: Some(false),
        directory: Some(tui.directory.clone().into()),
        ..SessionListInput::default()
    };
    tui.app.spawn(
        async move { client.session_list(&input).await },
        bind!(tui, |tui, _, result| match result.map(|response| response.data.into_iter().next()) {
            Ok(Some(session)) if fork_it => fork(&tui, session.id),
            Ok(session) => finish(&tui, session),
            Err(error) => {
                tui.toasts.error(error.to_string());
                finish(&tui, None);
            }
        }),
    );
}

fn fork(tui: &Tui, id: SessionID) {
    let client = tui.data.client().clone();
    tui.app.spawn(
        async move { client.session_fork(&SessionForkInput { session_id: id, before: None }).await },
        bind!(tui, |tui, _, result| match result {
            Ok(session) => finish(&tui, Some(session)),
            Err(error) => {
                tui.toasts.error(error.to_string());
                finish(&tui, None);
            }
        }),
    );
}

/// `finishStartup`: mounts the session `--continue` or `--fork` resolved to, which sends the pending startup prompt;
/// without one, home, which shows it unsent. A route the reader opened meanwhile mounts again only to take that prompt.
fn finish(tui: &Tui, session: Option<SessionInfo>) {
    let route = session.map_or(Route::Home, |session| {
        let id = session.id.clone();
        tui.data.remember(session);
        Route::Session { id }
    });
    // Before the navigation, whose frame refresh shows the tabs as the route lays out.
    tui.startup.resolving.set(false);
    settle_loading(tui);
    if tui.startup.arrive(&route) || !tui.mounted() || *tui.route() != route {
        return tui.navigate(route);
    }
    crate::frame::refresh(tui);
}

/// `StartupLoading` shows only once `--continue` or `--fork` has resolved this long, so a fast lookup never flashes it.
const LOADING_WAIT: Duration = Duration::from_millis(500);
/// Prevent flicker on a slow resume without covering an already usable session for seconds.
const LOADING_HOLD: Duration = Duration::from_millis(125);

/// The resolved session mounts: a loading indicator not shown yet never shows; one shown stays out its hold.
fn settle_loading(tui: &Tui) {
    if let Some(timer) = tui.startup.timer.take() {
        tui.app.cancel_timer(timer);
    }
    let Some(shown) = tui.startup.shown.get() else { return };
    if !opencode_tui_ui::motion::enabled(tui.config().info.animations) || !opencode_tui_ui::motion::running() {
        return hide_loading(tui);
    }
    let Some(left) = (shown + LOADING_HOLD).checked_duration_since(tui.app.now()).filter(|left| !left.is_zero()) else {
        return hide_loading(tui);
    };
    restyle_loading(tui);
    let timer = tui.app.set_timeout(
        left,
        bind!(tui, |tui, _| {
            tui.startup.timer.set(None);
            hide_loading(&tui);
        }),
    );
    tui.startup.timer.set(Some(timer));
}

/// `onCleanup`: the TUI ends, and with it any loading indicator and its timer.
pub(crate) fn end_loading(tui: &Tui) {
    if let Some(timer) = tui.startup.timer.take() {
        tui.app.cancel_timer(timer);
    }
    hide_loading(tui);
}

fn hide_loading(tui: &Tui) {
    tui.startup.shown.set(None);
    if let Some((view, ..)) = tui.startup.loading.take() {
        view.detach();
        tui.app.request_redraw();
    }
}

fn show_loading(tui: &Tui) {
    let app = &tui.app;
    let spinner = Spinner::new(app);
    let panel = View::new(app).padding_x(1).child(&spinner);
    let view = View::new(app)
        .absolute()
        .z_index(5000)
        .position(Edge::Left, 0)
        .position(Edge::Right, 0)
        .position(Edge::Bottom, 1)
        .justify(Justify::Center)
        .align_items(Align::Center)
        .child(&panel);
    opencode_tui_ui::root::add(app, &view);
    *tui.startup.loading.borrow_mut() = Some((view, panel, spinner));
    restyle_loading(tui);
}

/// Paints the loading indicator in the current theme and text, keeping its spinner turning.
pub(crate) fn restyle_loading(tui: &Tui) {
    let Some((_, panel, spinner)) = &*tui.startup.loading.borrow() else { return };
    let theme = tui.page();
    panel.bg(theme.background.raised.base);
    spinner.set_color(theme.text.muted);
    let text = if tui.startup.resolving() { "Loading session…" } else { "Finishing startup…" };
    spinner.set_label(Some(text.to_owned()));
    tui.app.request_redraw();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_prompt_requires_the_requested_model_and_variant() {
        let startup = Startup::new(Args { model: Some("p/family/model#high".into()), ..Args::default() });
        let mut choice = crate::local::Selection { model: Model::new("p", "family/model"), variant: None };
        assert!(!startup.selection_matches(None));
        assert!(!startup.selection_matches(Some(&choice)));
        choice.variant = Some("high".into());
        assert!(startup.selection_matches(Some(&choice)));
        choice.model.provider_id = "other".into();
        assert!(!startup.selection_matches(Some(&choice)));
    }
}
