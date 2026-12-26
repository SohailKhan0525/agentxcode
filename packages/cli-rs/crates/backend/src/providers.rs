//! Provider registration, key selection, and the catalog endpoints consumed by
//! the unmodified Rust client. No startup network traffic or full catalog parse.
mod config;
mod credentials;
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
}

pub struct Providers {
    sources: BTreeMap<String, Source>,
    credentials: Store,
    preferred: Option<Value>,
    data_dir: PathBuf,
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
            if !trusted && options["canonical"].is_string() {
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
        if sources.contains_key("openai")
            && let Some(options) = plan::options(data_dir)
        {
            sources.insert(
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
        Self {
            sources,
            credentials: Store::new(data_dir),
            preferred: config.preferred(),
            data_dir: data_dir.to_owned(),
        }
    }

    fn integration(&self, source: &Source, accounts: &[Account]) -> Value {
        let mut item = source.integration(accounts);
        if source.id == "openai" {
            plan::add_methods(&self.data_dir, &mut item);
        }
        item
    }

    pub fn handle(&mut self, method: &str, path: &str, body: &Value, location: &Value) -> Result<Value, String> {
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
            models.extend(source.models()?);
        }
        Ok(models)
    }

    fn default_info(&self) -> Result<Option<Value>, String> {
        let accounts = self.credentials.read()?;
        if let Some(preferred) = &self.preferred
            && let Some(source) = preferred["providerID"].as_str().and_then(|id| self.sources.get(id))
            && let Some(id) = preferred["id"].as_str()
            && source.enabled(&accounts)
            && let Some(row) = source.lookup(id)?
        {
            return Ok(Some(row.info));
        }
        // One provider at a time so resolving the default doesn't retain a
        // catalog for every environment key present on this device.
        let mut best: Option<Value> = None;
        for source in self.sources.values().filter(|s| s.enabled(&accounts)) {
            for model in source.models()? {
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
        let row = source.lookup(id)?.ok_or("Model unavailable. Choose a supported model with /models.")?;
        let opts = &source.options["models"][id];
        let mut headers = BTreeMap::new();
        for headers_obj in [&source.options["headers"], &source.options["settings"]["headers"], &opts["headers"]] {
            for (key, value) in headers_obj.as_object().into_iter().flatten() {
                let value = setting(value, source.trusted).ok_or("Missing provider header setting")?;
                headers.insert(key.to_ascii_lowercase(), value);
            }
        }
        let variant = selected["variant"].as_str().filter(|v| *v != "default").map(str::to_owned);
        if let Some(v) = &variant
            && !row.info["variants"].as_array().is_some_and(|items| items.iter().any(|item| item["id"] == *v))
        {
            return Err("Unsupported model variant. Choose another variant with /models.".into());
        }
        let api_key = setting(&opts["settings"]["apiKey"], source.trusted).or_else(|| source.key(&accounts));
        Ok(Endpoint {
            base_url: row.base_url,
            api_key,
            plan_data: (provider == plan::ID).then(|| self.data_dir.clone()),
            protocol: row.protocol,
            model: row.info["modelID"].as_str().unwrap_or(id).into(),
            headers,
            variant,
        })
    }
}

impl Source {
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
