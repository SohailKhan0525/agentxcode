//! Local Git checkout inventory. A linked checkout and its common repository
//! have one project ID. Never use a request's projectID as a filesystem path.
use crate::service::{App, Query, Result};
use opencode_util::path::realpath;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub const DIRTY: &str = "Worktree contains changes. Review the files before confirming deletion.";
const WRONG_PROJECT: &str = "Choose a checkout in this project.";
const NO_GIT: &str = "Install Git and open a local repository with at least one commit.";
const INVALID: &str = "Git operation failed. Check the local repository and its permissions.";
const TOO_BIG: &str = "Git output exceeds the local limit. Inspect the checkout with Git.";
const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
// /worktree receives an opaque ID, without a location. Remember the roots
// previously resolved by /location, /project or session creation in this server.
static ROOTS: Mutex<BTreeMap<String, PathBuf>> = Mutex::new(BTreeMap::new());
static CHANGES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static PROCESSES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

fn line(path: &Path) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 16384 {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path).ok()?.take(16385).read_to_string(&mut text).ok()?;
    let text = text.trim_end_matches(['\n', '\r']);
    (!text.is_empty() && text.len() <= 16384 && !text.chars().any(char::is_control)).then(|| text.to_owned())
}

fn checkout(dir: &Path) -> Result<PathBuf> {
    let path = realpath(dir).filter(|p| p.is_dir()).ok_or(WRONG_PROJECT)?;
    Ok(path.ancestors().find(|p| p.join(".git").exists()).unwrap_or(&path).to_owned())
}

fn is_repository(root: &Path) -> bool {
    let admin = root.join(".git");
    admin.is_dir() && !admin.is_symlink() && line(&admin.join("HEAD")).is_some()
}

// Validate both sides of Git's link. A stray .git file in an untrusted
// directory must not adopt the project identity of an unrelated checkout.
fn linked(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let file = root.join(".git");
    let admin = realpath(&root.join(line(&file)?.strip_prefix("gitdir: ")?))?;
    let entries = admin.parent()?;
    let common = entries.parent()?;
    if entries.file_name()? != "worktrees"
        || common.file_name()? != ".git"
        || realpath(&admin.join(line(&admin.join("commondir"))?))? != common
        || realpath(&admin.join(line(&admin.join("gitdir"))?))? != file
    {
        return None;
    }
    Some((common.parent()?.to_owned(), admin))
}

pub fn project(root: &Path) -> Value {
    let main = linked(root).map_or_else(|| root.to_owned(), |v| v.0);
    let id = opencode_local::lock::hash(&main.to_string_lossy());
    let mut roots = ROOTS.lock().unwrap();
    if roots.len() >= 1024 && !roots.contains_key(&id) {
        roots.pop_first();
    }
    roots.insert(id.clone(), main.clone());
    json!({"id":id,"canonical":main,"directory":root})
}

fn resolve(id: &str, dir: &Path) -> Result<PathBuf> {
    let known = ROOTS.lock().unwrap().get(id).cloned();
    if let Some(path) = known {
        return Ok(path);
    }
    let p = crate::routes::project(dir);
    if p["id"] == id {
        return Ok(PathBuf::from(p["canonical"].as_str().ok_or(WRONG_PROJECT)?));
    }
    Err("Unknown project. Reopen the project to refresh its worktrees.".into())
}

pub async fn vcs(dir: &Path) -> Result<Value> {
    let mut data = json!({"branch":{}});
    let Ok(root) = checkout(dir) else { return Ok(data) };
    let admin = linked(&root).map_or_else(|| root.join(".git"), |v| v.1);
    if !admin.is_symlink()
        && let Some(head) = line(&admin.join("HEAD"))
    {
        data["provider"] = json!("git");
        if let Some(name) = head.strip_prefix("ref: refs/heads/") {
            data["branch"]["current"] = json!(name);
        }
    }
    Ok(data)
}

fn git_command(dir: &Path) -> Result<Command> {
    let search = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<_> = std::env::split_paths(&search).filter(|p| p.is_absolute()).collect();
    let exe = if cfg!(windows) { "git.exe" } else { "git" };
    let path = dirs.iter().map(|p| p.join(exe)).find(|p| p.is_file()).ok_or(NO_GIT)?;
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut cmd = Command::new(path);
    cmd.current_dir(dir)
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("PATH", std::env::join_paths(dirs).map_err(|_| NO_GIT)?)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "protocol.allow=never",
            "-c",
            "credential.helper=",
            "-c",
            "gc.auto=0",
            "-c",
        ])
        .arg(format!("core.hooksPath={null}"));
    for name in ["SystemRoot", "TMPDIR", "TEMP", "TMP", "PREFIX", "LANG"] {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    Ok(cmd)
}

async fn run(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut process = git_command(dir)?.args(args).spawn().map_err(|_| NO_GIT)?;
    let mut bytes = Vec::new();
    process.stdout.take().ok_or(INVALID)?.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).await.map_err(|_| INVALID)?;
    if bytes.len() as u64 > MAX_OUTPUT {
        return Err(TOO_BIG.into());
    }
    if !process.wait().await.is_ok_and(|exit| exit.success()) {
        return Err(INVALID.into());
    }
    Ok(bytes)
}

// Checkout and status can start programs configured by the repository. Hooks
// and fsmonitor are disabled above. Reject executable filters before touching
// the index, and never relay arbitrary Git stderr or config values to the TUI.
pub async fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let limit = if args.first() == Some(&"worktree") { 90 } else { 20 };
    tokio::time::timeout(Duration::from_secs(limit), async {
        let _permit = PROCESSES.acquire().await.map_err(|_| INVALID)?;
        let keys = run(dir, &["config", "--includes", "--null", "--name-only", "--list"]).await?;
        for key in keys.split(|c| *c == 0) {
            if key == b"core.worktree"
                || key.starts_with(b"filter.")
                    && [b".clean".as_slice(), b".smudge", b".process"].iter().any(|suffix| key.ends_with(suffix))
            {
                return Err("Use Git directly for repositories with external filters or custom worktree roots.".into());
            }
        }
        run(dir, args).await
    })
    .await
    .map_err(|_| "Local Git operation timed out.")?
}

fn target(id: &Value, directory: &Value) -> Result<PathBuf> {
    let path = Path::new(directory.as_str().ok_or(WRONG_PROJECT)?);
    if !path.is_absolute() {
        return Err(WRONG_PROJECT.into());
    }
    let dir = realpath(path).filter(|p| p.is_dir()).ok_or(WRONG_PROJECT)?;
    if project(&checkout(&dir)?)["id"] != *id {
        return Err(WRONG_PROJECT.into());
    }
    Ok(dir)
}

// A session can outlive its checkout. The location recovery dialog may move
// that session to an existing checkout of the same recorded project.
pub async fn move_session(current: &Path, id: &Value, body: &Value) -> Result<PathBuf> {
    if current.try_exists().map_err(|_| WRONG_PROJECT)? && project(&checkout(current)?)["id"] != *id {
        return Err(WRONG_PROJECT.into());
    }
    target(id, &body["directory"])
}

mod changes;
mod inventory;

pub async fn route(app: &App, method: &str, parts: &[&str], q: &Query, body: &Value, dir: &Path) -> Result<Value> {
    if parts == ["api", "vcs", "status"] && method == "GET" {
        return Ok(json!({"location":{"directory":dir},"data":changes::status(dir).await?}));
    }
    let id = if method == "GET" { q.get("projectID").map(String::as_str) } else { body["projectID"].as_str() }
        .ok_or("Missing projectID")?;
    let main = resolve(id, dir)?;
    let home = realpath(&app.paths.home).ok_or("Cannot access the AgentXCode home directory.")?;
    let parent = home.join(".agentxcode-worktrees").join(id);
    let _change = CHANGES.lock().await;
    let reply = match (method, parts) {
        ("GET", ["api", "worktree"]) => return inventory::list(&main, &parent).await,
        ("POST", ["api", "worktree", "refresh"]) => {
            inventory::list(&main, &parent).await?;
            Value::Null
        }
        ("POST", ["api", "worktree"]) => inventory::create(&main, &parent, body).await?,
        ("DELETE", ["api", "worktree"]) => {
            inventory::remove(&main, &parent, body).await?;
            Value::Null
        }
        _ => return Err("Unknown worktree operation.".into()),
    };
    app.changed("worktree.updated", &json!({"directory":main}), json!({"projectID":id}));
    Ok(reply)
}

#[cfg(test)]
mod tests;
