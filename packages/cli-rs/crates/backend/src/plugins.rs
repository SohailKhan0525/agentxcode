//! Trusted, one-shot server commands. Discovery reads only global manifests.
//! Children receive a bounded JSON request, never the conversation or keys.
use crate::service::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

#[derive(Deserialize)]
struct Manifest {
    enabled: bool,
    description: String,
    command: Vec<String>,
}
fn valid(name: &str, entry: &Manifest) -> bool {
    #[cfg(windows)]
    let executable = |path: &Path| path.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe"));
    #[cfg(not(windows))]
    let executable = |_: &Path| true;
    !name.is_empty()
        && name.len() <= 32
        && name.bytes().all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == b'-')
        && entry.enabled
        && !entry.description.is_empty()
        && entry.description.len() <= 140
        && !entry.description.chars().any(char::is_control)
        && entry.command.first().map(Path::new).is_some_and(|p| p.is_absolute() && executable(p))
        && entry.command.len() <= 32
        && entry.command.iter().all(|a| !a.contains('\0') && a.len() <= 4096)
}
fn discover(config: &Path) -> BTreeMap<String, Manifest> {
    let mut entries = BTreeMap::new();
    let dir = config.join("server-plugins");
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return entries;
    }
    let Ok(files) = fs::read_dir(dir) else { return entries };
    for file in files.flatten().take(128) {
        if !file.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let name = file.file_name();
        let Some(key) = name.to_str().and_then(|s| s.strip_suffix(".json")) else { continue };
        let Ok(file) = fs::File::open(file.path()) else { continue };
        let mut bytes = Vec::new();
        if file.take(16385).read_to_end(&mut bytes).is_err() || bytes.len() > 16384 {
            continue;
        }
        let Ok(plugin) = serde_json::from_slice(&bytes) else { continue };
        if valid(key, &plugin) {
            entries.insert(format!("ext-{key}"), plugin);
        }
    }
    entries
}
pub fn list(config: &Path) -> Value {
    let mut out = vec![
        json!({"id":"agentxcode.providers","source":{"type":"builtin"},"features":{"server":true},"state":{"status":"active"}}),
    ];
    for (id, p) in discover(config) {
        out.push(json!({"id":id,"source":{"type":"local","path":p.command[0]},"features":{"server":true},"state":{"status":"active"}}));
    }
    Value::Array(out)
}
pub fn commands(config: &Path) -> Vec<Value> {
    discover(config).into_iter().map(|(name, plugin)| json!({"name":name,"description":plugin.description})).collect()
}
pub async fn expand(config: &Path, body: &Value) -> Result<String> {
    static LIMIT: Semaphore = Semaphore::const_new(2);
    let _permit = LIMIT.try_acquire().map_err(|_| "Server plugins busy. Retry in a moment.")?;
    let name = body["name"].as_str().ok_or("Missing command name")?;
    let plugin = discover(config).remove(name).ok_or("Unknown server plugin")?;
    let text = body["text"].as_str().unwrap_or_default();
    if text.len() > 16384
        || ["files", "agents", "skills"].iter().any(|key| body[key].as_array().is_some_and(|v| !v.is_empty()))
    {
        return Err("Plugin commands accept up to 16 KiB of plain text.".into());
    }
    if crate::session::contains_secret(text) {
        return Err("Remove credentials from the plugin input.".into());
    }
    let mut input = json!({"version":1,"command":name,"text":text}).to_string();
    input.push('\n');
    tokio::time::timeout(Duration::from_secs(10), run(config.join("server-plugins"), plugin, &input))
        .await
        .map_err(|_| "Server plugin timed out.")?
}
async fn run(dir: PathBuf, plugin: Manifest, input: &str) -> Result<String> {
    const FAILED: &str = "Server plugin failed. Check its executable and manifest.";
    const INVALID: &str = "Expected one UTF-8 JSON response with a prompt of at most 64 KiB.";
    let mut command = Command::new(&plugin.command[0]);
    command.args(&plugin.command[1..]).current_dir(dir).env_clear();
    for key in ["SystemRoot", "WINDIR", "LANG", "TMPDIR", "TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(key) {
            command.env(key, v);
        }
    }
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FAILED)?;
    child.stdin.take().ok_or(FAILED)?.write_all(input.as_bytes()).await.map_err(|_| FAILED)?;
    let mut bytes = Vec::new();
    child.stdout.take().ok_or(FAILED)?.take(65537).read_to_end(&mut bytes).await.map_err(|_| FAILED)?;
    if bytes.len() > 65536 {
        return Err(INVALID.into());
    }
    if !child.wait().await.map_err(|_| FAILED)?.success() {
        return Err(FAILED.into());
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    let message = value["prompt"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or(INVALID)?;
    if message.chars().any(|ch| ch.is_control() && ch != '\t' && ch != '\n') || crate::session::contains_secret(message)
    {
        return Err("Server plugin returned unsafe text or credentials.".into());
    }
    Ok(message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_plugins_can_be_registered() {
        let exec = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let mut m = Manifest { enabled: true, description: "Shorten a draft".into(), command: vec![exec] };
        assert!(valid("shorten", &m));
        assert!(!valid("../secret", &m));
        m.enabled = false;
        assert!(!valid("shorten", &m));
        m.enabled = true;
        m.command = vec!["./from-project".into()];
        assert!(!valid("shorten", &m));
    }
}
