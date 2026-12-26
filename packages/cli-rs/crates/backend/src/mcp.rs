//! Only global user settings can authorize a local executable. Never merge
//! server commands, environment or enable flags from the working directory.
//! Listing a server runs its initialization handshake. Calling a discovered
//! tool additionally requires the normal per-call approval in inference.

use futures_util::future::join_all;
use opencode_local::paths::Paths;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
};

mod stdio;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, String>;
const INVALID: &str = "Invalid local MCP configuration. Use an absolute executable path and literal arguments.";
const DISABLED: &str = "Set enabled to true for this trusted server in your global AgentXCode settings.";
const MAX_SERVERS: usize = 4;

// A toggle can only suspend or resume servers the user has authorized on disk.
// It never edits the user's configuration or persists to a project.
static PAUSED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

struct Server {
    name: String,
    command: Vec<String>,
    environment: BTreeMap<String, String>,
}

fn valid_key(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn parse(name: &str, config: &Value, enable_default: bool) -> Result<Option<Server>> {
    if !valid_key(name) || name.len() > 30 || name.contains("__") || name.ends_with('_') {
        return Err("Use a short alphanumeric MCP server name with single underscores or dashes.".into());
    }
    if !config.get("enabled").map_or(enable_default, |flag| flag == true) {
        return Ok(None);
    }
    if config["type"] != "local" {
        return Err("Only local stdio MCP servers are supported.".into());
    }
    let command: Vec<String> = serde_json::from_value(config["command"].clone()).map_err(|_| INVALID)?;
    let exe = Path::new(command.first().ok_or(INVALID)?);
    if !exe.is_absolute() || command.len() > 64 || command.iter().any(|arg| arg.contains('\0') || arg.len() > 8192) {
        return Err(INVALID.into());
    }
    // Windows batch files implicitly invoke a system shell, even via Command.
    #[cfg(windows)]
    if !exe.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) {
        return Err(INVALID.into());
    }
    let environment = match config.get("environment") {
        None => BTreeMap::new(),
        Some(value) => serde_json::from_value::<BTreeMap<String, String>>(value.clone()).map_err(|_| INVALID)?,
    };
    if environment.len() > 64
        || environment
            .iter()
            .any(|(key, value)| !valid_key(key) || key.len() > 128 || value.contains('\0') || value.len() > 8192)
    {
        return Err(INVALID.into());
    }
    Ok(Some(Server { name: name.to_owned(), command, environment }))
}

type Servers = BTreeMap<String, Result<Option<Server>>>;

fn settings(dir: &Path) -> Result<(PathBuf, Servers)> {
    let root = Paths::from_env().map_err(|_| INVALID)?.config;
    let config = crate::providers::mcp_config(dir)?;
    let mut servers = BTreeMap::new();
    let enabled = std::env::var("AGENTXCODE_ALLOW_MCP").as_deref() == Ok("1");
    if let Some(items) = config["servers"].as_object() {
        for (name, item) in items.iter().take(64) {
            if valid_key(name) && name.len() <= 64 {
                servers.insert(name.clone(), parse(name, item, enabled));
            }
        }
    }
    Ok((root, servers))
}

fn paused(name: &str) -> bool {
    PAUSED.lock().unwrap().contains(name)
}

pub async fn toggle(dir: &Path, name: &str, enabled: bool) -> Result<Value> {
    let (root, mut servers) = settings(dir)?;
    let server = servers.remove(name).ok_or("Unknown global MCP server.")??.ok_or(DISABLED)?;
    if enabled {
        stdio::Connection::discover(&server, &root).await?;
        PAUSED.lock().unwrap().remove(name);
    } else {
        PAUSED.lock().unwrap().insert(name.to_owned());
    }
    Ok(Value::Null)
}

pub async fn list(dir: &Path) -> Result<Value> {
    let (root, servers) = settings(dir)?;
    let mut count = 0;
    let mut rows = vec![];
    let mut tasks = Vec::new();
    for (name, item) in servers {
        let status = match item {
            Ok(None) => json!({"status":"disabled"}),
            Err(message) => json!({"status":"failed","error":message}),
            Ok(Some(_)) if paused(&name) => json!({"status":"disabled"}),
            Ok(Some(_)) if count >= MAX_SERVERS => {
                json!({"status":"failed","error":"Enable up to four local MCP servers."})
            }
            Ok(Some(server)) => {
                count += 1;
                let root = &root;
                tasks.push(async move {
                    let status = match stdio::Connection::discover(&server, root).await {
                        Ok(_) => json!({"status":"connected"}),
                        Err(message) => json!({"status":"failed","error":message}),
                    };
                    json!({"name":name,"status":status})
                });
                continue;
            }
        };
        rows.push(json!({"name":name,"status":status}));
    }
    rows.extend(join_all(tasks).await);
    Ok(Value::Array(rows))
}

fn definition(server: &str, tool: &mut Value) -> Option<Value> {
    let name = tool["name"].as_str()?;
    if !valid_key(name) || name.len() + server.len() + 7 > 64 {
        return None;
    }
    let full = format!("mcp__{server}__{name}");
    let mut schema = tool["inputSchema"].take();
    if schema["type"] != "object" || schema.to_string().len() > 8192 {
        return None;
    }
    if schema.get("properties").is_none() {
        schema["properties"] = json!({});
    }
    if schema.get("required").is_none() {
        schema["required"] = json!([]);
    }
    let fields = schema["properties"].as_object()?;
    if !schema["required"].as_array()?.iter().all(|v| v.as_str().is_some_and(|k| fields.contains_key(k))) {
        return None;
    }
    let description = tool["description"].as_str().unwrap_or("Local MCP tool");
    let description: String = description.chars().filter(|c| !c.is_control()).take(1024).collect();
    let def = json!({"name":full,"description":description,"parameters":schema});
    (!crate::session::contains_secret(&def.to_string())).then_some(def)
}

/// These definitions come from the MCP server. Never pass them to the
/// built-in validator, which assumes trusted, statically constructed schemas.
pub fn validate(definition: &Value, input: &Value) -> Result<()> {
    const BAD: &str = "Invalid MCP tool arguments.";
    let args = input.as_object().ok_or(BAD)?;
    let schema = &definition["parameters"];
    let encoded = input.to_string();
    if encoded.len() > 8192
        || crate::session::contains_secret(&encoded)
        || encoded.chars().any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        || schema["required"].as_array().ok_or(BAD)?.iter().any(|v| !v.as_str().is_some_and(|k| args.contains_key(k)))
    {
        return Err(BAD.into());
    }
    for (key, value) in args {
        let field = schema["properties"].get(key).ok_or(BAD)?;
        let valid = match field["type"].as_str() {
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("string") => value.is_string(),
            Some("array") => value.is_array(),
            Some("object") => value.is_object(),
            Some("null") => value.is_null(),
            None => true,
            _ => false,
        };
        if !valid || field["enum"].as_array().is_some_and(|choices| !choices.contains(value)) {
            return Err(BAD.into());
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct Tools {
    connections: BTreeMap<String, stdio::Connection>,
    offered: BTreeSet<String>,
}

impl Tools {
    pub async fn discover(dir: &Path, agent: &str, tools: &mut Vec<Value>) -> Self {
        let mut available = Self::default();
        if agent != "build" {
            return available;
        }
        let Ok((root, servers)) = settings(dir) else { return available };
        let active = servers
            .into_values()
            .filter_map(|item| item.ok().flatten())
            .filter(|server| !paused(&server.name))
            .take(MAX_SERVERS);
        let tasks = active.map(|server| {
            let cwd = &root;
            async move {
                let result = stdio::Connection::discover(&server, cwd).await;
                (server.name, result)
            }
        });
        let mut budget = 128 * 1024;
        for (name, result) in join_all(tasks).await {
            let Ok((client, definitions)) = result else { continue };
            for def in definitions {
                let size = def.to_string().len();
                if let Some(name) = def["name"].as_str()
                    && size <= budget
                    && available.offered.len() < 64
                    && available.offered.insert(name.to_owned())
                {
                    budget -= size;
                    tools.push(def);
                }
            }
            available.connections.insert(name, client);
        }
        available
    }

    pub async fn execute(&mut self, full: &str, input: &Value) -> Result<String> {
        const MISSING: &str = "The requested MCP tool is not available.";
        let (server, tool) = full.strip_prefix("mcp__").and_then(|s| s.split_once("__")).ok_or(MISSING)?;
        if !self.offered.contains(full) || paused(server) {
            return Err(MISSING.into());
        }
        let client = self.connections.get_mut(server).ok_or(MISSING)?;
        client.execute(tool, input).await
    }
}
