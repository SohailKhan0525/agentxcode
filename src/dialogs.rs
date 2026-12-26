//! Interaction state for the Rust port of the terminal dialogs. Selection is
//! transactional: dismissing a picker never changes the running conversation.
use super::*;
use crate::context;
use anyhow::Context;
use std::mem;

#[derive(Default)]
pub(super) struct Flow {
    provider: Option<Provider>,
    base: Option<String>,
    model: Option<String>,
    key: Option<String>,
    filter: String,
    field: &'static str,
    shell: String,
    all: bool,
    live: bool,
}

impl App {
    fn idle(&self) -> &Session {
        self.idle.as_ref().expect("dialog event while idle")
    }
    fn show(&mut self, kind: Kind, title: impl Into<String>, items: Vec<Item>) {
        self.modal = Some(Picker::new(kind, title, items));
    }
    fn field(&mut self, name: &'static str, title: &str, note: &str) {
        self.flow.field = name;
        self.show(Kind::Text, title, vec![Item::new("", note, "")]);
    }
    pub(super) fn clear_view(&mut self) {
        self.log = Log::default();
        self.history.clear();
        self.draft = Editor::default();
        self.index = 0;
    }
    pub(super) fn show_session(&mut self) {
        self.clear_view();
        if let Some(session) = &self.idle {
            for turn in session.turns() {
                self.log
                    .push(Role::User, context::user_text(&turn.question));
                self.log.push(Role::Answer, &turn.answer);
            }
        }
    }

    pub(super) fn actions(&mut self) {
        let mut items = vec![];
        if self.session.pending {
            items.push(Item::new("Review changes", "Apply or discard", "changes"));
        }
        items.extend(
            COMMANDS
                .iter()
                .map(|(cmd, label)| Item::new(*label, format!("/{cmd}"), *cmd)),
        );
        items.extend([
            Item::new("Attach file", "@", "attach"),
            Item::new("Browse project files", "Local", "browse"),
            Item::new("Search project text", "Local", "search"),
            Item::new("Read project file", "Local", "read-file"),
            Item::new("Add task", "Local", "add-task"),
            Item::new("List tasks", "Local", "list-tasks"),
            Item::new("Complete task", "Local", "done-task"),
            Item::new("Show context", "Local", "context"),
            Item::new("Save session locally", "Markdown via /export", "rename"),
            Item::new("Delete saved session", "Local", "delete-session"),
            Item::new("Switch recent model", "F2", "recent"),
            Item::new("Refresh model list", "Contact current provider", "live"),
            Item::new("Use previous fork", "Local", "return"),
            Item::new("Forget session key", "Return to local", "forget"),
        ]);
        self.show(Kind::Actions, "Commands", items);
    }

    pub(super) fn command(&mut self, cmd: &str, arg: &str) {
        if self.work.is_some() {
            return;
        }
        self.flow = Flow::default();
        let result = self.dispatch(cmd, arg);
        if let Err(err) = result {
            self.fail(err);
        }
    }

    fn dispatch(&mut self, cmd: &str, arg: &str) -> Result<()> {
        match cmd {
            "exit" => self.exit = true,
            "connect" if arg.is_empty() => self.connect("Connect a provider"),
            "connect" if arg.starts_with("http://") => self.local_url(arg)?,
            "connect" => self.open_provider(providers::lookup(arg)?, true),
            "models" => {
                let (args, live) = if arg == "--live" {
                    ("", true)
                } else if let Some(rest) = arg.strip_suffix(" --live") {
                    (rest, true)
                } else {
                    (arg, false)
                };
                let (name, filter) = split(args);
                let active = self.idle().provider().unwrap_or(providers::LOCAL);
                let service = if name.is_empty() {
                    active
                } else {
                    providers::lookup(name)?
                };
                self.flow.filter = filter.into();
                self.flow.all = name.is_empty() && !live;
                if service.local() || live {
                    self.flow.live = live;
                    let base = if service.local() {
                        self.idle().base().map(str::to_string)
                    } else {
                        None
                    };
                    self.discover(service, base);
                } else {
                    self.flow.provider = Some(service);
                    self.model_menu(vec![], None);
                }
            }
            "agents" if arg.is_empty() => self.show(
                Kind::Agents,
                "Select agent",
                vec![
                    Item::new("Build", "Chat and propose edits to @files", "build"),
                    Item::new("Plan", "Plan without writes", "plan"),
                    Item::new("Explore", "Local-only project lookups", "explore"),
                    Item::new("Review", "Find regressions in @files", "review"),
                    Item::new("Debug", "Diagnose without writes", "debug"),
                ],
            ),
            "agents" => self.action(format!("/agents {arg}"), Effect::Quiet),
            "cd" if arg.is_empty() => self.field("cd", "Change project", "Enter a directory path"),
            "cd" | "open" if !arg.is_empty() => {
                let session = self.idle.as_mut().unwrap();
                let before = session.root.clone();
                session.change_project(arg)?;
                if before != session.root {
                    self.dir = Self::project_label(&session.root);
                    self.session = Status::from(session.as_ref());
                    self.clear_view();
                    self.editor = Editor::default();
                }
            }
            "sessions" | "open" if arg.is_empty() => {
                let mut items: Vec<_> = self
                    .idle()
                    .recent()?
                    .into_iter()
                    .map(|(id, summary)| Item::new(summary, "Recent", id))
                    .collect();
                let mut list = String::new();
                self.idle.as_mut().unwrap().run(
                    "/sessions",
                    |chunk| list.push_str(chunk),
                    &AtomicBool::new(false),
                )?;
                if list != "No checkpoints" {
                    items.extend(
                        list.lines()
                            .map(|name| Item::new(name, "Saved locally", name)),
                    );
                }
                if cmd == "open" {
                    items.insert(0, Item::new("Open project", "Change directory", ":cd"));
                }
                items.push(Item::new("New session", "Ctrl+X N", ":new"));
                if !self.idle().turns().is_empty() {
                    items.push(Item::new("Save current session", "Local only", ":save"));
                }
                self.show(
                    Kind::Sessions,
                    if cmd == "open" {
                        "Open session or project"
                    } else {
                        "Switch session"
                    },
                    items,
                );
            }
            "sessions" => self.action(format!("/sessions {arg}"), Effect::Restore),
            "new" | "clear" => self.action("/new".into(), Effect::Fresh),
            "themes" if arg.is_empty() => self.show(
                Kind::Themes,
                "Select theme",
                vec![
                    Item::new("Reef", "Jade", "reef"),
                    Item::new("Iris", "Violet", "iris"),
                    Item::new("Ember", "Amber", "ember"),
                ],
            ),
            "themes" => self.action(format!("/themes {arg}"), Effect::Quiet),
            "settings" => self.show(
                Kind::Actions,
                "Settings",
                vec![
                    Item::new("Change theme", "/themes", "themes"),
                    Item::new(
                        if self.session.motion {
                            "Reduce motion"
                        } else {
                            "Enable motion"
                        },
                        "Busy indicator",
                        "motion",
                    ),
                    Item::new("Change agent", "/agents", "agents"),
                    Item::new("Connect provider", "/connect", "connect"),
                    Item::new("Forget session key", "Return to local", "forget"),
                ],
            ),
            "btw" if arg.is_empty() => {
                self.editor.set("/btw ".into());
            }
            "review" if arg.is_empty() => self.show(
                Kind::Actions,
                "Review",
                vec![
                    Item::new("Review a file", "Choose a project file", "review-file"),
                    Item::new("Review agent", "Ask about @files", "review-agent"),
                ],
            ),
            "rename" if arg.is_empty() => {
                self.field("rename", "Save session", "Name · letters, digits, - or _")
            }
            "find" if arg.is_empty() => self.field("find", "Find in session", "Search messages"),
            "editor" => self.editing = true,
            "export" => self.action("/export".into(), Effect::Output),
            "copy" => {
                let text = &self
                    .idle()
                    .turns()
                    .last()
                    .context("No response to copy.")?
                    .answer;
                self.copy = Some(text.clone());
                self.log
                    .push(Role::Advice, "Clipboard request sent to the terminal.");
            }
            "undo" => self.action("/undo".into(), Effect::Undo),
            "redo" => self.action("/redo".into(), Effect::Redo),
            "fork" => self.action(format!("/fork {arg}"), Effect::Restore),
            "init" => self.action("/init".into(), Effect::Preview),
            "help" | "highlights" | "timeline" | "find" | "status" | "usage" | "rename" => {
                self.action(format!("/{cmd} {arg}"), Effect::Output)
            }
            "btw" | "compact" | "review" => {
                self.log.push(Role::User, &format!("/{cmd} {arg}"));
                self.log.push(Role::Answer, "");
                self.launch(Job::Run(format!("/{cmd} {arg}")), Effect::Output);
            }
            _ => anyhow::bail!("Unknown command. Type / for commands."),
        }
        Ok(())
    }

    fn fail(&mut self, err: anyhow::Error) {
        self.flow = Flow::default();
        self.mention = None;
        self.log.push(Role::Error, &format!("{err:#}"));
    }

    pub(super) fn connect(&mut self, title: &str) {
        self.flow = Flow::default();
        let mut rows = vec![
            Item::new("Local models", "Ollama · LM Studio · llama.cpp", "local"),
            Item::new("Local server URL", "Set a port or API base", "url"),
        ];
        rows.extend(providers::services().iter().map(|p| {
            let detail = if self.idle().ready(*p) {
                "Key available"
            } else {
                p.variable
            };
            Item::new(provider_title(p.name), detail, p.name)
        }));
        rows.push(Item::new(
            "Custom provider",
            "AGENTXCODE_REMOTE_URL",
            "custom",
        ));
        self.show(Kind::Connect, title, rows);
    }

    fn local_url(&mut self, arg: &str) -> Result<()> {
        let mut base = crate::model::normalize(arg)?;
        if !base["http://".len()..].contains('/') {
            base.push_str("/v1");
        }
        self.discover(providers::LOCAL, Some(base));
        Ok(())
    }

    pub(super) fn open_provider(&mut self, p: Provider, replace_key: bool) {
        self.flow = Flow {
            provider: Some(p),
            ..Flow::default()
        };
        if p.local() {
            self.discover(p, None);
            return;
        }
        if p.name == "custom"
            && let Err(err) = p.endpoint()
        {
            self.fail(err);
            return;
        }
        if !self.idle().ready(p) {
            self.ask_key(p);
        } else if replace_key {
            self.show(
                Kind::Actions,
                format!("Connect {}", provider_title(p.name)),
                vec![
                    Item::new("Use available key", "Select a model", "use-key"),
                    Item::new("Enter another API key", "Session only", "new-key"),
                ],
            );
        } else {
            self.model_menu(vec![], None);
        }
    }

    fn ask_key(&mut self, p: Provider) {
        self.show(
            Kind::Key,
            format!("{} API key", provider_title(p.name)),
            vec![],
        );
    }

    fn discover(&mut self, service: Provider, base: Option<String>) {
        let key = if self.flow.provider.is_some_and(|p| p.name == service.name) {
            self.flow.key.clone()
        } else {
            self.flow.key = None;
            None
        };
        self.flow.provider = Some(service);
        self.flow.base = base.clone();
        self.launch(Job::Discover(service, base, key), Effect::Discover);
    }
    pub(super) fn listed(&mut self, mut listing: Listing) {
        self.flow.provider = Some(listing.service);
        self.flow.base = listing.base;
        listing
            .ids
            .retain(|id| providers::valid_model(id) && id != "auto");
        self.model_menu(listing.ids, None);
    }
    pub(super) fn unavailable(&mut self, text: &str) {
        let local = self.flow.provider.is_some_and(|p| p.local());
        if !local || !self.flow.all {
            self.log.push(Role::Advice, text);
        }
        self.model_menu(
            vec![],
            Some(if local {
                "Local offline"
            } else {
                "Live list unavailable"
            }),
        );
    }

    fn model_menu(&mut self, ids: Vec<String>, reason: Option<&str>) {
        let service = self.flow.provider.unwrap_or(providers::LOCAL);
        let mut rows = vec![];
        let current = provider_title(service.name);
        let source = if service.local() {
            self.flow.base.as_deref().unwrap_or("Local")
        } else {
            current
        };
        let custom = |p: Provider| {
            Item::new(
                "Enter model ID",
                provider_title(p.name),
                format!("id {}", p.name),
            )
        };
        let group = |p: Provider| {
            let mut rows = Vec::new();
            for id in p.catalog() {
                rows.push(Item::new(
                    id,
                    provider_title(p.name),
                    format!("{} {id}", p.name),
                ));
            }
            rows
        };
        if !ids.is_empty() {
            rows.extend(
                ids.into_iter()
                    .map(|id| Item::new(&id, source, format!("{} {id}", service.name))),
            );
            rows.push(custom(service));
        } else if service.local() {
            rows.push(Item::new(
                "Connect a provider",
                "Local server unavailable",
                "connect",
            ));
            rows.push(Item::new(
                "Set local URL",
                "Ollama · LM Studio · llama.cpp",
                "url",
            ));
            rows.push(custom(service));
        } else {
            rows.extend(group(service));
            rows.push(custom(service));
        }
        if !service.local() && !self.flow.live {
            rows.push(Item::new(
                "Refresh from provider",
                "Network request",
                "refresh",
            ));
        }
        if self.flow.all {
            if !service.local() {
                rows.push(Item::new(
                    "Local models",
                    "Discover on this device",
                    "local",
                ));
            }
            for p in providers::services()
                .iter()
                .copied()
                .filter(|p| p.name != service.name)
            {
                rows.extend(group(p));
            }
        }
        let title = if let Some(reason) = reason {
            format!("Models · {reason}")
        } else if self.flow.all {
            "Select model".into()
        } else {
            format!("Select model · {current}")
        };
        self.show(Kind::Models, title, rows);
        if !self.flow.filter.is_empty() {
            self.modal.as_mut().unwrap().set_query(&self.flow.filter);
        }
    }

    fn select_model(&mut self, p: Provider, id: &str) -> Result<()> {
        anyhow::ensure!(
            providers::valid_model(id) && id != "auto",
            "Choose a valid model ID."
        );
        if self.flow.provider.is_none_or(|prev| prev.name != p.name) {
            self.flow.key = None;
            self.flow.base = None;
        }
        self.flow.provider = Some(p);
        self.flow.model = Some(id.to_owned());
        if p.local() {
            return self.commit_model();
        }
        if self.flow.key.is_none() && !self.idle().ready(p) {
            self.ask_key(p);
        } else if self.idle().provider_label() == p.name && self.flow.key.is_none() {
            self.commit_model()?;
        } else {
            self.show(
                Kind::Confirm,
                "Send prompts and attachments?",
                vec![
                    Item::new("Cancel", "Keep current provider", "cancel"),
                    Item::new(
                        format!("Use {}", provider_title(p.name)),
                        "Charges may apply",
                        "allow",
                    ),
                ],
            );
        }
        Ok(())
    }

    fn commit_model(&mut self) -> Result<()> {
        let mut flow = mem::take(&mut self.flow);
        let p = flow.provider.context("No provider selected")?;
        let id = flow.model.take().context("No model selected")?;
        let session = self.idle.as_mut().unwrap();
        let changed = session.provider_label() != p.name
            || session.base() != flow.base.as_deref()
            || flow.key.is_some();
        let previous = session.model.clone();
        session.choose(p, &id, flow.base, flow.key)?;
        self.session = Status::from(session.as_ref());
        if changed {
            self.clear_view();
            self.recent_models.clear();
        } else if previous != id && previous != "auto" {
            self.recent_models.retain(|s| s != &previous && s != &id);
            self.recent_models.insert(0, previous);
            self.recent_models.truncate(8);
        }
        Ok(())
    }

    pub(super) fn cycle_model(&mut self) {
        if let Some(next) = self.recent_models.first().cloned()
            && let Ok(p) = self.idle().provider()
        {
            let base = self.idle().base().map(str::to_owned);
            let older = self.session.model.clone();
            self.flow = Flow {
                provider: Some(p),
                model: Some(next),
                base,
                ..Flow::default()
            };
            if let Err(err) = self.commit_model() {
                self.fail(err);
            } else if self.recent_models.len() > 1 && self.recent_models[0] == older {
                self.recent_models.rotate_left(1);
            }
        } else {
            self.command("models", "");
        }
    }

    pub(super) fn files(&mut self) {
        match context::file_names(&self.idle().root, "") {
            Ok(names) => {
                let rows = names
                    .into_iter()
                    .map(|name| Item::new(&name, "", name.clone()))
                    .collect();
                self.show(Kind::Files, "Select file", rows);
            }
            Err(e) => self.fail(e),
        }
    }

    pub(super) fn review_changes(&mut self) {
        self.show(
            Kind::Confirm,
            "Review changes",
            vec![
                Item::new("View diff", "Read before saving", "diff"),
                Item::new("Apply changes", "Write reviewed files", "apply"),
                Item::new("Discard changes", "Keep files unchanged", "discard"),
            ],
        );
    }
    pub(super) fn confirm_shell(&mut self, command: &str) {
        if command.is_empty() {
            self.editor.set("!".into());
            return;
        }
        if command.len() > 2048 || command.chars().any(char::is_control) {
            self.log
                .push(Role::Error, "Enter one command up to 2048 bytes.");
            return;
        }
        self.flow = Flow {
            shell: command.into(),
            ..Flow::default()
        };
        self.log.push(Role::User, &format!("!{command}"));
        self.show(
            Kind::Confirm,
            "Run local shell command?",
            vec![
                Item::new("Cancel", "Leave files unchanged", "cancel"),
                Item::new("Run once", "Uses your local permissions", "run"),
            ],
        );
    }

    pub(super) fn outcome(&mut self, result: Outcome) {
        if matches!(result, Outcome::Stay) {
            return;
        }
        let Some(picker) = self.modal.take() else {
            return;
        };
        if let Outcome::Submit(value) = result
            && let Err(e) = self.route(picker.kind, value, picker.typed_path().is_some())
        {
            self.fail(e);
        }
        if self.modal.is_none() && self.work.is_none() {
            self.flow = Flow::default();
            self.mention = None;
        }
    }
    fn route(&mut self, kind: Kind, value: String, typed_path: bool) -> Result<()> {
        let target = self.flow.provider.unwrap_or(providers::LOCAL);
        match kind {
            Kind::Connect if value == "url" => {
                self.show(Kind::LocalUrl, "Local HTTP API base", vec![])
            }
            Kind::Connect => self.open_provider(providers::lookup(&value)?, true),
            Kind::LocalUrl => self.local_url(&value)?,
            Kind::Key => {
                providers::validate_key(&value)?;
                self.flow.key = Some(value);
                if let Some(id) = self.flow.model.clone() {
                    self.select_model(target, &id)?;
                } else {
                    self.model_menu(vec![], None);
                }
            }
            Kind::ModelId => self.select_model(target, value.trim())?,
            Kind::Models => match value.as_str() {
                "connect" => self.connect("Connect a provider"),
                "url" => self.show(Kind::LocalUrl, "Local HTTP API base", vec![]),
                "local" => self.open_provider(providers::LOCAL, false),
                "refresh" => {
                    self.flow.live = true;
                    self.discover(target, None);
                }
                _ => {
                    let (name, id) = split(&value);
                    if name == "id" {
                        let p = providers::lookup(id)?;
                        self.flow.provider = Some(p);
                        self.show(
                            Kind::ModelId,
                            format!("{} model ID", provider_title(p.name)),
                            vec![],
                        );
                    } else {
                        self.select_model(providers::lookup(name)?, id)?;
                    }
                }
            },
            Kind::Agents => self.command("agents", &value),
            Kind::Themes => self.command("themes", &value),
            Kind::Sessions => match value.as_str() {
                ":cd" => self.command("cd", ""),
                ":new" => self.command("new", ""),
                ":save" => self.command("rename", ""),
                _ => self.command("sessions", &value),
            },
            Kind::Files => {
                // Only split manually entered ranges. A picker result like
                // 'file#2' always names the literal file on disk.
                let reference = if typed_path
                    && let Some((path, range)) = value.rsplit_once('#')
                    && range
                        .bytes()
                        .all(|c| c.is_ascii_digit() || c == b'-' || c == b'L')
                {
                    format!("{}#{range}", context::reference(path))
                } else {
                    context::reference(&value)
                };
                match self.flow.field {
                    "read" => self.action(format!("/read {value}"), Effect::Output),
                    "review" => self.editor.set(format!("/review {reference} ")),
                    _ => {
                        if let Some(pos) = self.mention.take()
                            && self
                                .editor
                                .text
                                .get(pos..)
                                .is_some_and(|s| s.starts_with('@'))
                        {
                            self.editor.text.remove(pos);
                            self.editor.cursor = pos;
                        }
                        self.editor.insert(&reference);
                    }
                }
            }
            Kind::Text => {
                let name = self.flow.field;
                match name {
                    "find" | "rename" | "cd" => self.command(name, &value),
                    "todo" | "done" | "grep" | "delete" => {
                        self.action(format!("/{name} {value}"), Effect::Output)
                    }
                    _ => {}
                }
            }
            Kind::Confirm => match value.as_str() {
                "allow" => self.commit_model()?,
                "run" => {
                    let command = mem::take(&mut self.flow.shell);
                    self.log.push(Role::Answer, "");
                    self.launch(Job::Shell(command), Effect::Output);
                }
                "diff" => self.action("/diff".into(), Effect::Output),
                "apply" => self.action("/apply".into(), Effect::Output),
                "discard" => self.action("/drop".into(), Effect::Output),
                _ => {}
            },
            Kind::Actions => match value.as_str() {
                "changes" => self.review_changes(),
                "use-key" => self.model_menu(vec![], None),
                "new-key" => self.ask_key(target),
                "attach" => self.files(),
                "read-file" | "review-file" => {
                    self.flow.field = if value == "read-file" {
                        "read"
                    } else {
                        "review"
                    };
                    self.files();
                }
                "review-agent" => self.command("agents", "review"),
                "add-task" => self.field("todo", "Add task", "Local to this session"),
                "done-task" => self.field("done", "Complete task", "Enter task number"),
                "delete-session" => self.field(
                    "delete",
                    "Delete saved session",
                    "Enter the exact name to delete locally",
                ),
                "search" => self.field("grep", "Search project", "Local text search"),
                "list-tasks" => self.action("/tasks".into(), Effect::Output),
                "browse" => self.action("/files".into(), Effect::Output),
                "context" => self.action("/context".into(), Effect::Output),
                "motion" => self.action(
                    format!("/motion {}", if self.session.motion { "off" } else { "on" }),
                    Effect::Quiet,
                ),
                "return" => self.action("/back".into(), Effect::Restore),
                "recent" => self.cycle_model(),
                "live" => self.command("models", "--live"),
                "forget" => {
                    self.idle
                        .as_mut()
                        .unwrap()
                        .choose(providers::LOCAL, "auto", None, None)?;
                    self.session = Status::from(self.idle());
                    self.clear_view();
                    self.recent_models.clear();
                }
                _ => self.command(&value, ""),
            },
        }
        Ok(())
    }
}

fn provider_title(name: &str) -> &str {
    match name {
        "local" => "Local",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "gemini" => "Google Gemini",
        "mimo" => "Xiaomi MiMo",
        "openrouter" => "OpenRouter",
        "deepseek" => "DeepSeek",
        "xai" => "xAI",
        "huggingface" => "Hugging Face",
        "nvidia" => "NVIDIA",
        "custom" => "Custom",
        other => other,
    }
}
