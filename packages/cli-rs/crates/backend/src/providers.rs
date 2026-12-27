//! Provider registration, key selection, and the catalog endpoints consumed by
//! the Rust client. Verify authenticated model access before display and use.
mod config;
mod credentials;
mod discovery;
mod effort;
pub(crate) use discovery::reject;
pub(crate) use effort::Efforts;
mod models;
#[cfg(test)]
mod tests;

use crate::plan;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub(crate) use config::endpoint;
use config::{Config, setting, variable};
use credentials::{Account, Store};
use opencode_local::model_pref::is_hosted_provider;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: Option<String>,
    pub plan_data: Option<PathBuf>,
    pub protocol: String,
    pub model: String,
    pub headers: BTreeMap<String, String>,
    pub variant: Option<String>,
    pub thinking_budget: Option<u32>,
    pub(crate) guard: crate::inference::Guard,
}

#[derive(Deserialize)]
struct Catalog {
    name: String,
    env: Vec<String>,
    start: usize,
    end: usize,
}

static INDEX: LazyLock<BTreeMap<String, Catalog>> = LazyLock::new(|| {
    serde_json::from_slice(include_bytes!(concat!(env!("OUT_DIR"), "/providers.json"))).expect("bundled provider index")
});

struct Source {
    id: String,
    name: String,
    env: Vec<String>,
    trusted: bool,
    options: Value,
    catalog: Option<&'static Catalog>,
}

struct Model {
    info: Value,
    base_url: String,
    protocol: String,
    redirected: bool,
    budgeted: bool,
}

pub struct Providers {
    sources: BTreeMap<String, Source>,
    credentials: Store,
    configured_secrets: crate::inference::Guard,
    preferred: Option<Value>,
    plan_enabled: bool,
    data_dir: PathBuf,
}

// Return flags only. The doctor must not expose provider or MCP settings.
pub(crate) fn diagnostic_flags(dir: &Path, config_dir: &Path) -> Result<(bool, bool), String> {
    let config = Config::load_in(dir, config_dir)?;
    let manual = config.user["providers"]
        .as_object()
        .is_some_and(|entries| entries.values().any(|provider| provider["settings"]["discovery"] == false));
    let mcp = config.user["mcp"]["servers"]
        .as_object()
        .is_some_and(|entries| entries.values().any(|server| server["enabled"] == true));
    Ok((manual, mcp))
}

pub(crate) fn mcp_config(dir: &Path) -> Result<Value, String> {
    Ok(Config::load(dir)?.user["mcp"].clone())
}

/// Only publish preferences that the TUI consumes. In particular, a provider
/// configuration may include an API key and private request headers.
pub fn config_entries(dir: &Path, config_dir: &Path) -> Result<Value, String> {
    let config = Config::load_in(dir, config_dir)?;
    let mut entries = vec![json!({"type":"directory","path":config_dir})];
    let mut info = json!({});
    if let Some(model) = config.preferred()
        && model["providerID"].as_str().is_some_and(valid_id)
    {
        info["model"] = json!({"providerID":model["providerID"],"model":model["id"]});
        if model["variant"].is_string() {
            info["model"]["variant"] = model["variant"].clone();
        }
    }
    if let Some(agent) = config.user["default_agent"].as_str().or_else(|| config.project["default_agent"].as_str()) {
        info["default_agent"] = json!(agent);
    }
    if info.as_object().is_some_and(|fields| !fields.is_empty()) {
        entries.push(json!({"type":"document","info":info}));
    }
    Ok(Value::Array(entries))
}

impl Providers {
    pub fn load(project: &Path, data_dir: &Path) -> Result<Self, String> {
        Ok(Self::new(Config::load(project)?, data_dir))
    }

    fn new(config: Config, data_dir: &Path) -> Self {
        let mut sources = BTreeMap::new();
        let user = &config.user["providers"];
        let project = &config.project["providers"];
        let ids = INDEX
            .keys()
            .chain(user.as_object().into_iter().flat_map(|map| map.keys()))
            .chain(project.as_object().into_iter().flat_map(|map| map.keys()));
        for id in ids {
            if id == plan::ID
                || sources.contains_key(id)
                || !valid_id(id)
                || !allowed(id, &config.user)
                || !allowed(id, &config.project)
            {
                continue;
            }
            // Never combine an endpoint or headers from a project with a
            // credential or other setting from a trusted source.
            let trusted = INDEX.contains_key(id) || user[id].is_object();
            let options = if trusted { &user[id] } else { &project[id] };
            if blocked(options) || blocked(&project[id]) {
                continue;
            }
            let canonical = options["canonical"].as_str().unwrap_or(id);
            let catalog = INDEX.get(canonical);
            // A built-in ID may already have a saved key. A config alias
            // must use its own ID, never repoint that key to another vendor.
            if (!trusted && options["canonical"].is_string()) || (INDEX.contains_key(id) && canonical != id) {
                continue;
            }
            if options["settings"].get("baseURL").is_some()
                && setting(&options["settings"]["baseURL"], trusted).and_then(|s| endpoint(&s)).is_none()
            {
                continue;
            }
            let name = options["name"].as_str().or_else(|| catalog.map(|c| c.name.as_str())).unwrap_or(id);
            let env = if trusted {
                match options["env"].as_array() {
                    Some(keys) => keys.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                    None if canonical != id => Vec::new(),
                    None => catalog
                        .map(|c| c.env.iter().filter(|key| credential_variable(key)).cloned().collect())
                        .unwrap_or_default(),
                }
            } else {
                Vec::new()
            };
            sources.insert(
                id.clone(),
                Source { id: id.clone(), name: name.into(), env, trusted, options: options.clone(), catalog },
            );
        }
        let plan_enabled = sources.contains_key("openai")
            && [&config.user, &config.project].into_iter().all(|doc| {
                !doc["disabled_providers"].as_array().is_some_and(|ids| ids.iter().any(|id| id == plan::ID))
            });
        let mut providers = Self {
            plan_enabled,
            sources,
            credentials: Store::new(data_dir),
            configured_secrets: config.secrets(),
            preferred: config.preferred(),
            data_dir: data_dir.to_owned(),
        };
        providers.sync_plan();
        providers
    }

    fn sync_plan(&mut self) {
        self.sources.remove(plan::ID);
        if self.plan_enabled
            && let Some(options) = plan::options(&self.data_dir)
        {
            self.sources.insert(
                plan::ID.to_owned(),
                Source {
                    id: plan::ID.to_owned(),
                    name: "Using ChatGPT plan".into(),
                    env: vec![],
                    trusted: true,
                    options,
                    catalog: None,
                },
            );
        }
    }

    fn integration(&self, source: &Source, accounts: &[Account]) -> Value {
        let mut item = source.integration(accounts);
        if source.id == "openai" {
            plan::add_methods(&self.data_dir, &mut item);
        }
        item
    }

    pub fn handle(&self, method: &str, path: &str, body: &Value, location: &Value) -> Result<Value, String> {
        let route = path.trim_matches('/').split('/').collect::<Vec<_>>();
        let data = match (method, route.as_slice()) {
            ("GET", ["api", "credential"]) => return Ok(json!({"data":self.credentials.read()?})),
            ("POST", ["api", "credential"]) => {
                let id = body["integrationID"].as_str().ok_or("Missing provider")?;
                self.require_trusted(id)?;
                return self.credentials.add(id, body, true);
            }
            ("PATCH" | "DELETE", ["api", "credential", id]) => return self.credentials.update(id, method, body),
            ("POST", ["api", "credential", id, "activate"]) => return self.credentials.update(id, "activate", body),
            ("POST", ["api", "integration", id, "connect", "key"]) => {
                self.require_trusted(id)?;
                return self.credentials.add(id, body, false);
            }
            ("GET", ["api", "integration"]) => {
                let accounts = self.credentials.read()?;
                Value::Array(
                    self.sources
                        .values()
                        .filter(|s| s.trusted && s.id != plan::ID)
                        .map(|s| self.integration(s, &accounts))
                        .collect(),
                )
            }
            ("GET", ["api", "integration", id]) => {
                self.integration(self.require_trusted(id)?, &self.credentials.read()?)
            }
            ("GET", ["api", "provider"]) => {
                let accounts = self.credentials.read()?;
                Value::Array(self.sources.values().filter(|s| s.enabled(&accounts)).map(Source::provider).collect())
            }
            ("GET", ["api", "provider", id]) => self.sources.get(*id).ok_or("Unknown provider")?.provider(),
            ("GET", ["api", "model"]) => {
                let mut models = self.models()?.into_iter().map(|row| row.info).collect::<Vec<_>>();
                models.sort_by_key(|m| std::cmp::Reverse(m["time"]["released"].as_i64()));
                Value::Array(models)
            }
            ("GET", ["api", "model", "default"]) => self.default_info()?.unwrap_or(Value::Null),
            _ => return Err("This provider operation is unavailable in the Rust service".into()),
        };
        let mut reply = json!({"location":location});
        reply["data"] = data;
        Ok(reply)
    }

    fn require_trusted(&self, id: &str) -> Result<&Source, String> {
        self.sources.get(id).filter(|source| source.trusted && source.id != plan::ID).ok_or_else(|| {
            "No such integration. Configure custom destinations in your user config before connecting a key.".into()
        })
    }

    fn models(&self) -> Result<Vec<Model>, String> {
        let mut models = Vec::new();
        let accounts = self.credentials.read()?;
        for source in self.sources.values().filter(|source| source.enabled(&accounts)) {
            models.extend(source.available(&accounts)?);
        }
        Ok(models)
    }

    fn default_info(&self) -> Result<Option<Value>, String> {
        let accounts = self.credentials.read()?;
        if let Some(preferred) = &self.preferred
            && let Some(source) = preferred["providerID"].as_str().and_then(|id| self.sources.get(id))
            && let Some(id) = preferred["id"].as_str()
            && source.enabled(&accounts)
            && let Some(mut row) = source.lookup(id)?
            && source.allowed(&mut row, &accounts)
        {
            return Ok(Some(row.info));
        }
        // Never silently reroute a configured but unavailable default to
        // a different API account or to a subscription.
        if self.preferred.is_some() {
            return Ok(None);
        }
        // A ChatGPT connection never implicitly opts the user into API billing.
        // On plan lookup failure, require an explicit model selection.
        if self.plan_enabled && crate::chatgpt::connected(&self.data_dir) {
            let Some(source) = self.sources.get(plan::ID) else { return Ok(None) };
            return Ok(source.available(&accounts)?.into_iter().next().map(|model| model.info));
        }
        // One provider at a time so resolving the default doesn't retain a
        // catalog for every environment key present on this device.
        let mut best: Option<Value> = None;
        for source in self.sources.values().filter(|s| s.enabled(&accounts)) {
            for model in source.available(&accounts)? {
                if model.info["status"] != "deprecated"
                    && best
                        .as_ref()
                        .is_none_or(|row| model.info["time"]["released"].as_i64() > row["time"]["released"].as_i64())
                {
                    best = Some(model.info);
                }
            }
        }
        Ok(best)
    }

    pub fn default_model(&self) -> Option<Value> {
        let model = self.default_info().ok()??;
        let mut selection = json!({"providerID":model["providerID"],"id":model["id"]});
        if let Some(preferred) = &self.preferred
            && preferred["id"] == selection["id"]
            && preferred["providerID"] == selection["providerID"]
            && preferred["variant"].is_string()
        {
            selection["variant"] = preferred["variant"].clone();
        }
        Some(selection)
    }

    pub fn resolve(&self, model: &Value) -> Result<Endpoint, String> {
        let fallback;
        let selected = if model.is_null() {
            fallback =
                self.default_model().ok_or("Connect a provider with /connect, then select a model with /models.")?;
            &fallback
        } else {
            model
        };
        let provider = selected["providerID"].as_str().ok_or("Missing provider ID")?;
        let id = selected["id"].as_str().ok_or("Missing model ID")?;
        let accounts = self.credentials.read()?;
        let source = self
            .sources
            .get(provider)
            .filter(|s| s.enabled(&accounts))
            .ok_or("Provider unavailable. Connect it with /connect or check the provider settings.")?;
        let mut row = source.lookup(id)?.ok_or("Model unavailable. Choose a supported model with /models.")?;
        let mut target = source.target(&row, &accounts)?;
        if !source.permitted(&mut row, &target, &accounts) {
            return Err("Model is not verified for this connection. Check /connect and reopen /models.".into());
        }
        if provider == plan::ID {
            target.plan_data = Some(self.data_dir.clone());
        }
        let variant = match selected.get("variant") {
            None | Some(Value::Null) => None,
            Some(Value::String(v)) if v == "default" => None,
            Some(Value::String(v)) => Some(v.to_owned()),
            _ => return Err("Invalid variant. Choose a supported effort with /variant.".into()),
        };
        if let Some(v) = &variant
            && !row.info["variants"].as_array().is_some_and(|items| items.iter().any(|item| item["id"] == *v))
        {
            return Err(
                "Unsupported model variant. Choose an available effort or the provider default with /variant.".into()
            );
        }
        if row.budgeted {
            target.thinking_budget = variant.as_deref().and_then(effort::budget);
        }
        target.variant = variant;
        // Guard all configured keys, including credentials hidden by an
        // active account, a model override or this project's provider filter.
        target.guard = self.configured_secrets.clone();
        let mut guard = crate::inference::Guard::for_endpoint(&target);
        // A saved key may still work after a different account is selected.
        for account in &accounts {
            guard.add(account.key());
        }
        for name in INDEX
            .values()
            .flat_map(|catalog| &catalog.env)
            .map(String::as_str)
            .filter(|name| credential_variable(name))
            .chain(["OPENCODE_PASSWORD", "OPENCODE_SERVER_PASSWORD"])
        {
            if let Some(value) = variable(name) {
                guard.add(&value);
            }
        }
        crate::chatgpt::protect_tokens(&self.data_dir, &mut guard);
        target.guard = guard;
        Ok(target)
    }
}

impl Source {
    fn available(&self, accounts: &[Account]) -> Result<Vec<Model>, String> {
        Ok(self.models()?.into_iter().filter_map(|mut row| self.allowed(&mut row, accounts).then_some(row)).collect())
    }

    fn allowed(&self, row: &mut Model, accounts: &[Account]) -> bool {
        self.target(row, accounts).is_ok_and(|target| self.permitted(row, &target, accounts))
    }

    fn target(&self, row: &Model, accounts: &[Account]) -> Result<Endpoint, String> {
        let id = row.info["id"].as_str().ok_or("Missing model ID")?;
        let opts = &self.options["models"][id];
        let provider = &self.options["settings"];
        // Per-model routes and keys are new authorization boundaries. Never
        // inherit the active account or private headers when changing one.
        let model_route = opts["settings"].get("baseURL").is_some()
            || (opts.get("baseURL").is_some() && provider.get("baseURL").is_none());
        let independent = model_route || opts["settings"].get("apiKey").is_some();
        let explicit_key = |value: &Value| setting(value, self.trusted).ok_or("Missing model or provider API key");
        let api_key = if independent {
            if let Some(key) = opts["settings"].get("apiKey") {
                Some(explicit_key(key)?)
            } else if self.key(accounts).is_some() {
                return Err("A separate model destination requires its own explicit API key.".into());
            } else {
                None
            }
        } else if row.redirected {
            if let Some(key) = provider.get("apiKey") {
                Some(explicit_key(key)?)
            } else if self.key(accounts).is_some() {
                return Err("Use an explicit key or a separate provider for a different API host.".into());
            } else {
                None
            }
        } else {
            self.key(accounts)
        };
        let mut headers = BTreeMap::new();
        let headers_for =
            [&self.options["headers"], &provider["headers"], &opts["headers"], &opts["settings"]["headers"]];
        for headers_obj in &headers_for[if independent { 2 } else { 0 }..] {
            for (key, value) in headers_obj.as_object().into_iter().flatten() {
                let value = setting(value, self.trusted).ok_or("Missing provider header setting")?;
                let key = key.to_ascii_lowercase();
                if api_key.is_some() && matches!(key.as_str(), "authorization" | "x-api-key" | "x-goog-api-key") {
                    return Err("Remove conflicting authentication headers.".into());
                }
                headers.insert(key, value);
            }
        }
        Ok(Endpoint {
            base_url: row.base_url.clone(),
            api_key,
            plan_data: None,
            protocol: row.protocol.clone(),
            model: row.info["modelID"].as_str().unwrap_or(id).into(),
            headers,
            variant: None,
            thinking_budget: None,
            guard: Default::default(),
        })
    }

    fn env_key(&self) -> Option<(&str, String)> {
        self.env.iter().find_map(|name| variable(name).map(|value| (name.as_str(), value)))
    }

    fn key(&self, accounts: &[Account]) -> Option<String> {
        let configured = setting(&self.options["settings"]["apiKey"], self.trusted);
        if !self.trusted {
            return configured;
        }
        accounts
            .iter()
            .find(|entry| entry.provider == self.id && entry.active)
            .map(|entry| entry.key().to_owned())
            .or_else(|| self.env_key().map(|(_, key)| key))
            .or(configured)
    }

    fn enabled(&self, accounts: &[Account]) -> bool {
        self.key(accounts).is_some()
            || self.options["settings"]["baseURL"].is_string()
            || self.catalog.is_none() && self.options["models"].is_object()
    }

    fn provider(&self) -> Value {
        let package = self.options["package"].as_str().unwrap_or("@opencode/ai/providers/openai-compatible");
        let mut info = json!({"id":self.id,"name":self.name,"activation":"enabled","package":package});
        if self.trusted {
            info["integrationID"] = json!(if self.id == plan::ID { "openai" } else { &self.id });
        }
        info
    }

    fn integration(&self, accounts: &[Account]) -> Value {
        let mut methods = vec![json!({"type":"key","label":"API key"})];
        if !self.env.is_empty() {
            methods.push(json!({"type":"env","names":self.env}));
        }
        let mut credentials = accounts.iter().filter(|entry| entry.provider == self.id).collect::<Vec<_>>();
        credentials.sort_by_key(|account| !account.active);
        let mut connections = credentials.into_iter().map(Account::public).collect::<Vec<_>>();
        if let Some((name, _)) = self.env_key() {
            connections.push(json!({"type":"env","name":name}));
        }
        json!({"id":self.id, "name":self.name,"methods":methods,"connections":connections})
    }
}

fn blocked(options: &Value) -> bool {
    options["disabled"] == true
        || options["canonical"].as_str().is_some_and(is_hosted_provider)
        || options["package"].as_str().is_some_and(|pkg| {
            let name = pkg.to_ascii_lowercase();
            name == "@opencode/ai/providers/opencode" || name.starts_with("@opencode/ai/providers/opencode/")
        })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !is_hosted_provider(id)
        && id.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn allowed(id: &str, doc: &Value) -> bool {
    doc["enabled_providers"].as_array().is_none_or(|ids| ids.iter().any(|v| v == id))
        && !doc["disabled_providers"].as_array().is_some_and(|ids| ids.iter().any(|v| v == id))
}

// Avoid mistaking an account ID, cloud location or credentials filename for a key.
fn credential_variable(name: &str) -> bool {
    (name.ends_with("_KEY")
        || name.ends_with("_TOKEN")
        || name.ends_with("_PAT")
        || name.ends_with("_APIKEY")
        || name == "AWS_BEARER_TOKEN_BEDROCK")
        && name != "AWS_SECRET_ACCESS_KEY"
}
