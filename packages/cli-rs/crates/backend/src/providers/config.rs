//! Project config can supply a custom endpoint. It cannot redirect a built-in
//! provider, resolve environment references, or inherit a user's credentials.
use std::env;
use std::fs;
use std::io;
use std::path::Path;

use opencode_local::{jsonc, paths::Paths};
use serde_json::{Value, json};
use url::Url;

pub(super) struct Config {
    pub user: Value,
    pub project: Value,
}

impl Config {
    pub fn load(root: &Path) -> Result<Self, String> {
        let paths = Paths::from_env().map_err(|_| "No home directory for AgentXCode")?;
        Self::load_in(root, &paths.config)
    }

    pub fn load_in(root: &Path, config_dir: &Path) -> Result<Self, String> {
        let mut user = json!({});
        let mut project = json!({});
        // Older AgentXCode releases used the upstream filename. Only trust
        // that legacy name in our own application directory, never in a repo.
        if directory(config_dir) {
            if config_dir.file_name().is_some_and(|name| name == "agentxcode") {
                for name in ["config.json", "opencode.json", "opencode.jsonc"] {
                    file(&mut user, &config_dir.join(name), true)?;
                }
            }
            for name in ["agentxcode.json", "agentxcode.jsonc"] {
                file(&mut user, &config_dir.join(name), true)?;
            }
        }
        if let Some(path) = env::var_os("AGENTXCODE_CONFIG").filter(|p| !p.is_empty()) {
            file(&mut user, Path::new(&path), false)?;
        }
        if let Ok(content) = env::var("AGENTXCODE_CONFIG_CONTENT")
            && !content.trim().is_empty()
        {
            document(&mut user, &content)?;
        }
        if !matches!(env::var("AGENTXCODE_DISABLE_PROJECT_CONFIG").as_deref(), Ok("1" | "true")) {
            let mut dirs = Vec::new();
            for path in root.ancestors() {
                dirs.push(path);
                if path.join(".git").exists() {
                    break;
                }
            }
            for path in dirs.into_iter().rev() {
                for base in [path.to_path_buf(), path.join(".agentxcode")] {
                    if directory(&base) {
                        for name in ["agentxcode.json", "agentxcode.jsonc"] {
                            file(&mut project, &base.join(name), true)?;
                        }
                    }
                }
            }
        }
        Ok(Self { user, project })
    }

    // This inventory is for local filtering only. A project cannot use
    // interpolation here to read arbitrary environment variables.
    pub(super) fn secrets(&self) -> crate::inference::Guard {
        let mut guard = crate::inference::Guard::default();
        for (config, trusted) in [(&self.user, true), (&self.project, false)] {
            for provider in config["providers"].as_object().into_iter().flat_map(|map| map.values()) {
                if trusted {
                    for name in provider["env"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                        if let Some(value) = variable(name) {
                            guard.add(&value);
                        }
                    }
                }
                let models = provider["models"].as_object().into_iter().flat_map(|map| map.values());
                for entry in std::iter::once(provider).chain(models) {
                    if let Some(key) = setting(&entry["settings"]["apiKey"], trusted) {
                        guard.add(&key);
                    }
                    for headers in [&entry["headers"], &entry["settings"]["headers"]] {
                        for (name, value) in headers.as_object().into_iter().flatten() {
                            if let Some(value) = setting(value, trusted) {
                                guard.add_header(name, &value);
                            }
                        }
                    }
                }
            }
        }
        guard
    }

    pub fn preferred(&self) -> Option<Value> {
        [&self.user, &self.project].into_iter().find_map(|doc| {
            let model = &doc["model"];
            let (provider, id, variant) = if let Some(name) = model.as_str() {
                let (provider, id) = name.split_once('/')?;
                let mut parts = id.splitn(2, '#');
                (provider, parts.next()?, parts.next())
            } else {
                (
                    model["providerID"].as_str()?,
                    model["model"].as_str().or_else(|| model["id"].as_str())?,
                    model["variant"].as_str(),
                )
            };
            let mut selection = json!({"providerID":provider,"id":id});
            if let Some(variant) = variant {
                selection["variant"] = json!(variant);
            }
            Some(selection)
        })
    }
}

fn directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

fn file(value: &mut Value, path: &Path, optional: bool) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if optional && meta.is_symlink() => return Ok(()),
        Err(e) if optional && e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_file() && meta.len() <= 2 * 1024 * 1024 => {}
        _ => return Err(format!("Cannot read configuration {}", path.display())),
    }
    let content = fs::read_to_string(path).map_err(|_| format!("Cannot read configuration {}", path.display()))?;
    document(value, &content)
}

fn document(target: &mut Value, content: &str) -> Result<(), String> {
    let mut doc = jsonc::parse(content.trim_start_matches('\u{feff}'))
        .filter(Value::is_object)
        .ok_or("Invalid AgentXCode config, expected a JSON object")?;
    // Older provider entries used singular provider, options and npm.
    if doc.get("providers").is_none()
        && let Some(old) = doc.get_mut("provider")
    {
        let entries = old.take();
        doc["providers"] = entries;
    }
    if let Some(providers) = doc.get_mut("providers").and_then(Value::as_object_mut) {
        for provider in providers.values_mut().filter(|p| p.is_object()) {
            for (from, to) in [("options", "settings"), ("npm", "package")] {
                if provider.get(to).is_none()
                    && let Some(value) = provider.get_mut(from)
                {
                    let value = value.take();
                    provider[to] = value;
                }
            }
        }
    }
    merge(target, doc);
    Ok(())
}

pub(super) fn merge(value: &mut Value, patch: Value) {
    match (value, patch) {
        (Value::Object(target), Value::Object(fields)) => {
            for (name, field) in fields {
                merge(target.entry(name).or_insert(Value::Null), field);
            }
        }
        (value, patch) => *value = patch,
    }
}

pub(super) fn setting(value: &Value, trusted: bool) -> Option<String> {
    let raw = value.as_str()?.trim();
    if let Some(key) = raw.strip_prefix("{env:").and_then(|v| v.strip_suffix('}')) {
        return trusted.then(|| variable(key)).flatten();
    }
    (!raw.is_empty() && !raw.contains("{env:") && !raw.contains("{file:")).then(|| raw.to_owned())
}

pub(super) fn variable(key: &str) -> Option<String> {
    if key.is_empty() || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return None;
    }
    env::var(key).ok().filter(|s| !s.is_empty())
}

pub(crate) fn endpoint(value: &str) -> Option<Url> {
    // The CLI's ASCII-only IDNA adapter cannot normalize non-ASCII hostnames.
    if !value.is_ascii() || value.contains(['$', '{', '}', '\\', '%']) || value.chars().any(char::is_whitespace) {
        return None;
    }
    let url = value.parse::<Url>().ok()?;
    let host = url.host_str()?.trim_end_matches('.');
    if host == "opencode.ai"
        || host.ends_with(".opencode.ai")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    (url.scheme() == "https" || (url.scheme() == "http" && loopback(&url))).then_some(url)
}

pub(super) fn loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}
