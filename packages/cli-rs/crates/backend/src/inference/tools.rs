//! Local actions. The caller asks for approval on each complete input before
//! dispatch. File tools stay in the project and never invoke external programs.
//! Shell is a separate opt-in capability and runs with the user's OS permissions.

use super::Result;
use crate::session::Change;
use opencode_local::paths::Paths;
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;

const FILE_LIMIT: usize = 1024 * 1024;
const OUTPUT_LIMIT: usize = 48 * 1024;
const INVALID: &str = "Invalid tool arguments.";
const BLOCKED: &str = "Only ordinary files and directories inside the project are allowed.";
const TRUNCATED: &str = "\n[Results truncated. Narrow the search or request fewer lines.]";

fn shell_enabled() -> bool {
    std::env::var("AGENTXCODE_ALLOW_SHELL").as_deref() == Ok("1")
}

pub(super) fn definitions(agent: &str) -> Vec<Value> {
    if agent == "worker" {
        return Vec::new();
    }
    let mut tools = Vec::new();
    let mut add = |name: &str, description: &str, properties: Value, required: &[&str]| {
        tools.push(json!({"name":name,"description":description,
            "parameters":{"type":"object","properties":properties,"required":required}}));
    };
    let string = json!({"type":"string"});
    let number = json!({"type":"integer"});
    let boolean = json!({"type":"boolean"});
    add(
        "read",
        "Read project text with line numbers, or list a directory. Offset is 1-based.",
        json!({"path":string,"offset":number,"limit":number}),
        &["path"],
    );
    add("list", "List the contents of a project directory.", json!({"path":string}), &[]);
    add(
        "glob",
        "Find project files by glob, e.g. src/**/*.rs.",
        json!({"pattern":string,"path":string,"limit":number}),
        &["pattern"],
    );
    add(
        "grep",
        "Find lines matching a regex or literal text. Optional include is a file glob.",
        json!({"pattern":string,"path":string,"include":string,"literal":boolean,"caseSensitive":boolean,"limit":number}),
        &["pattern"],
    );
    if agent == "build" {
        add(
            "write",
            "Create or overwrite a project text file. The parent directory must exist.",
            json!({"path":string,"content":string}),
            &["path", "content"],
        );
        add(
            "edit",
            "Replace a unique exact string in a file. Set replaceAll for repeated matches.",
            json!({"path":string,"oldString":string,"newString":string,"replaceAll":boolean}),
            &["path", "oldString", "newString"],
        );
        if shell_enabled() {
            add(
                "shell",
                "Request explicit approval for a single shell command in the project. No interactive input.",
                json!({"command":string}),
                &["command"],
            );
        }
    }
    tools
}

/// Validate against the same declarations that the model saw. In particular a
/// second, differently named path or command cannot mask the one we execute.
pub(super) fn validate(def: &Value, input: &Value) -> Result<()> {
    let fields = input.as_object().ok_or(INVALID)?;
    let schema = &def["parameters"];
    for key in schema["required"].as_array().unwrap() {
        if !fields.contains_key(key.as_str().unwrap()) {
            return Err(INVALID.into());
        }
    }
    for (key, value) in fields {
        let valid = match schema["properties"][key]["type"].as_str() {
            Some("integer") => value.as_u64().is_some_and(|n| n > 0),
            Some("boolean") => value.is_boolean(),
            Some("string") => value.as_str().is_some_and(|s| {
                let multiline = matches!(key.as_str(), "oldString" | "newString" | "content");
                let limit = if multiline {
                    FILE_LIMIT
                } else if key == "command" {
                    2048
                } else {
                    4096
                };
                s.len() <= limit
                    && s.chars().all(|c| {
                        (multiline && matches!(c, '\n' | '\r' | '\t'))
                            || (!c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
                    })
            }),
            _ => false,
        };
        if !valid {
            return Err(INVALID.into());
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) async fn execute(directory: PathBuf, name: String, input: Value) -> Result<String> {
    tracked(directory, name, input).await.map(|(output, _)| output)
}

pub(super) async fn tracked(directory: PathBuf, name: String, input: Value) -> Result<(String, Option<Change>)> {
    if name == "shell" {
        if !shell_enabled() {
            return Err("Shell execution is disabled.".into());
        }
        return shell(&directory, input["command"].as_str().ok_or(INVALID)?).await.map(|text| (text, None));
    }
    tokio::task::spawn_blocking(move || {
        let mut change = None;
        let output = apply(&directory, &name, &input, &mut change)?;
        Ok((output, change))
    })
    .await
    .map_err(|_| "File operation interrupted.")?
}

fn accessible(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.chars().any(char::is_control)
        && !name.contains([':', '\\'])
        && !name.ends_with([' ', '.'])
        && !matches!(
            lower.as_str(),
            ".git"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".npmrc"
                | ".netrc"
                | ".pypirc"
                | ".opencode"
                | ".agentxcode"
                | "opencode.json"
                | "opencode.jsonc"
                | "agentxcode.json"
                | "agentxcode.jsonc"
                | "rust-sessions"
                | "native-credentials.json"
                | "chatgpt-models.json"
                | "service.json"
                | "credentials.json"
                | "auth.json"
                | "id_rsa"
                | "id_ed25519"
        )
        && !lower.starts_with(".env")
        && !lower.starts_with(".credentials-")
        && !lower.starts_with("opencode.db")
        && !lower.starts_with("agentxcode.db")
        && !(lower.starts_with("service-") && lower.ends_with(".json"))
        && !lower.ends_with(".pem")
        && !lower.ends_with(".key")
}

// Protect both applications even when the working directory is the user's
// home, an XDG root, or a directory inside a private application tree.
struct PrivatePaths(Vec<PathBuf>);

impl PrivatePaths {
    fn new() -> Self {
        let mut roots = Vec::new();
        if let Ok(paths) = Paths::from_env() {
            for path in [paths.data, paths.state, paths.config, paths.cache] {
                roots.push(path.with_file_name("opencode"));
                roots.push(path);
            }
        }
        for key in ["AGENTXCODE_CONFIG", "OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR"] {
            if let Some(path) = std::env::var_os(key).filter(|v| !v.is_empty()) {
                roots.push(PathBuf::from(path));
            }
        }
        for root in &mut roots {
            if let Ok(path) = root.canonicalize() {
                *root = path;
            }
        }
        Self(roots)
    }

    fn permits(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
        if !accessible(name) || self.0.iter().any(|root| path == root) {
            return false;
        }
        // Also guard default locations if XDG variables changed after setup.
        if name.eq_ignore_ascii_case("opencode") || name.eq_ignore_ascii_case("agentxcode") {
            let parent = path.parent().and_then(Path::file_name).and_then(|v| v.to_str()).unwrap_or_default();
            if matches!(
                parent.to_ascii_lowercase().as_str(),
                ".config" | ".cache" | "share" | "state" | "roaming" | "local" | "application support"
            ) {
                return false;
            }
        }
        true
    }
}

fn regular(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    if meta.is_file() && std::os::unix::fs::MetadataExt::nlink(meta) > 1 {
        return false;
    }
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(meta) & 0x400 != 0 {
        return false;
    }
    meta.is_dir() || meta.is_file()
}

fn resolve(root: &Path, path: &str, create: bool, private: &PrivatePaths) -> Result<PathBuf> {
    if path.len() > 4096 || path.is_empty() {
        return Err(INVALID.into());
    }
    let mut target = root.to_owned();
    let mut parts = Path::new(path).components().peekable();
    while let Some(part) = parts.next() {
        if part == Component::CurDir {
            continue;
        }
        let Component::Normal(name) = part else { return Err(BLOCKED.into()) };
        target.push(name);
        if !private.permits(&target) {
            return Err(BLOCKED.into());
        }
        match fs::symlink_metadata(&target) {
            Ok(meta) if regular(&meta) => {}
            Err(e) if create && parts.peek().is_none() && e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err("Path does not exist.".into()),
            _ => return Err(BLOCKED.into()),
        }
    }
    if !target.canonicalize().is_ok_and(|p| p.starts_with(root)) {
        return Err(BLOCKED.into());
    }
    Ok(target)
}

#[cfg(test)]
fn files(directory: &Path, name: &str, input: &Value) -> Result<String> {
    apply(directory, name, input, &mut None)
}

// Replay only through the same private-path, symlink and hard-link guards as the original write.
pub(crate) fn snapshot_target(directory: &Path, path: &str) -> Result<PathBuf> {
    let root = directory.canonicalize().map_err(|_| BLOCKED)?;
    let private = PrivatePaths::new();
    if root.ancestors().any(|base| base.file_name().is_some() && !private.permits(base)) {
        return Err(BLOCKED.into());
    }
    let target = resolve(&root, path, true, &private)?;
    if target == root {
        return Err(BLOCKED.into());
    }
    Ok(target)
}

fn apply(directory: &Path, name: &str, input: &Value, change: &mut Option<Change>) -> Result<String> {
    let root = directory.canonicalize().map_err(|_| BLOCKED)?;
    let path = match input.get("path") {
        None if matches!(name, "list" | "glob" | "grep") => ".",
        _ => input["path"].as_str().ok_or(INVALID)?,
    };
    let private = PrivatePaths::new();
    if root.ancestors().any(|base| base.file_name().is_some() && !private.permits(base)) {
        return Err(BLOCKED.into());
    }
    let target = resolve(&root, path, name == "write", &private)?;
    match name {
        "read" if target.is_file() => {
            let (skip, limit) = pagination(input, 2000)?;
            let mut out = String::new();
            for (line, text) in read(&target)?.lines().enumerate().skip(skip).take(limit) {
                if !append(&mut out, &format!("{}: {text}", line + 1)) {
                    break;
                }
            }
            Ok(out)
        }
        "list" | "read" => {
            let (skip, limit) = pagination(input, 2000)?;
            let mut out = String::new();
            let mut names = fs::read_dir(target)
                .map_err(|_| "Cannot list this directory.")?
                .take(8192)
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    if !private.permits(&entry.path()) {
                        return None;
                    }
                    let kind = entry.file_type().ok()?;
                    if kind.is_dir() { Some(format!("{name}/")) } else { kind.is_file().then_some(name) }
                })
                .collect::<Vec<_>>();
            names.sort_unstable();
            for entry in names.into_iter().skip(skip).take(limit) {
                if !append(&mut out, &entry) {
                    break;
                }
            }
            Ok(out)
        }
        "grep" | "glob" => search(&root, target, name, input, &private),
        "write" | "edit" if target != root => {
            if let Ok(meta) = fs::metadata(&target)
                && (!meta.is_file() || meta.len() > FILE_LIMIT as u64 || meta.permissions().readonly())
            {
                return Err("Expected a writable project text file up to 1 MiB.".into());
            }
            let before = match fs::symlink_metadata(&target) {
                Ok(_) => Some(read(&target)?),
                Err(e) if name == "write" && e.kind() == std::io::ErrorKind::NotFound => None,
                _ => return Err(BLOCKED.into()),
            };
            let content = if name == "edit" {
                edited(before.as_deref().ok_or(BLOCKED)?, input)?
            } else {
                input["content"].as_str().ok_or(INVALID)?.to_owned()
            };
            if content.len() > FILE_LIMIT || content.contains('\0') {
                return Err("Only UTF-8 text files up to 1 MiB are supported.".into());
            }
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                let mode = fs::metadata(&target).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o600);
                options.mode(mode);
            }
            let temp = target.with_file_name(format!(".agentx-{:016x}.tmp", rand::random::<u64>()));
            opencode_util::busy::replace(&target, &temp, &options, content.as_bytes())
                .map_err(|_| "Could not write the project file.")?;
            let output = format!("Wrote {} bytes to {path}.", content.len());
            if before.as_deref() != Some(&content) {
                *change = Some(Change::new(root, path.to_owned(), before, content));
            }
            Ok(output)
        }
        _ => Err(INVALID.into()),
    }
}

fn read(path: &Path) -> Result<String> {
    let mut text = String::new();
    fs::File::open(path)
        .map_err(|_| "Cannot open this file.")?
        .take((FILE_LIMIT + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|_| "Cannot read this file as UTF-8.")?;
    if text.len() > FILE_LIMIT || text.contains('\0') {
        return Err("Only UTF-8 text files up to 1 MiB are supported.".into());
    }
    Ok(text)
}

fn edited(text: &str, input: &Value) -> Result<String> {
    let old = input["oldString"].as_str().filter(|s| !s.is_empty()).ok_or(INVALID)?;
    let new = input["newString"].as_str().ok_or(INVALID)?;
    let matches = text.matches(old).count();
    if matches == 0 {
        return Err("No exact match. Read the latest file first.".into());
    }
    if matches > 1 && input["replaceAll"] != true {
        return Err("Multiple matches. Provide more context or use replaceAll.".into());
    }
    if text.len().saturating_add(matches.saturating_mul(new.len().saturating_sub(old.len()))) > FILE_LIMIT {
        return Err("The edited file would exceed 1 MiB.".into());
    }
    Ok(text.replace(old, new))
}

fn pagination(input: &Value, default: u64) -> Result<(usize, usize)> {
    let number = |name: &str, fallback| match input.get(name) {
        Some(v) => v.as_u64().filter(|n| *n > 0).ok_or(INVALID),
        None => Ok(fallback),
    };
    let start = number("offset", 1)?.min(1_000_000) as usize;
    let limit = number("limit", default)?.min(2000) as usize;
    Ok((start - 1, limit))
}

fn append(out: &mut String, line: &str) -> bool {
    let left = OUTPUT_LIMIT.saturating_sub(out.len());
    if line.len() >= left {
        out.push_str(&line[..line.floor_char_boundary(left)]);
        out.push_str(TRUNCATED);
        return false;
    }
    out.push_str(line);
    out.push('\n');
    true
}

fn glob(pattern: &str) -> Result<Regex> {
    if pattern.len() > 1024 || pattern.is_empty() {
        return Err(INVALID.into());
    }
    let mut expr = if pattern.contains('/') { "^" } else { "^(?:.*/)?" }.to_owned();
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' if chars.next_if_eq(&'*').is_some() => {
                expr.push_str(if chars.next_if_eq(&'/').is_some() { "(?:.*/)?" } else { ".*" });
            }
            '*' => expr.push_str("[^/]*"),
            '?' => expr.push_str("[^/]"),
            '{' => {
                let group = chars.by_ref().take_while(|c| *c != '}').collect::<String>();
                expr.push_str(&format!("(?:{})", group.split(',').map(regex::escape).collect::<Vec<_>>().join("|")));
            }
            c => expr.push_str(&regex::escape(&c.to_string())),
        }
    }
    expr.push('$');
    RegexBuilder::new(&expr).size_limit(512 * 1024).build().map_err(|_| "Invalid file pattern.".into())
}

fn search(root: &Path, target: PathBuf, name: &str, input: &Value, private: &PrivatePaths) -> Result<String> {
    let pattern = input["pattern"].as_str().filter(|s| !s.is_empty() && s.len() <= 1024).ok_or(INVALID)?;
    let filter = if name == "glob" { Some(glob(pattern)?) } else { input["include"].as_str().map(glob).transpose()? };
    let grep = if name == "grep" {
        let regex = if input["literal"] == true { regex::escape(pattern) } else { pattern.to_owned() };
        Some(
            RegexBuilder::new(&regex)
                .size_limit(512 * 1024)
                .case_insensitive(input["caseSensitive"] == false)
                .build()
                .map_err(|_| "Invalid or overly complex regular expression.")?,
        )
    } else {
        None
    };
    let (_, mut remaining) = pagination(input, 100)?;
    let mut stack = vec![target];
    let mut out = String::new();
    let mut bytes = 0;
    let mut count = 0;
    while let Some(path) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&path) else { continue };
        if !regular(&meta) {
            continue;
        }
        if meta.is_dir() {
            let Ok(entries) = fs::read_dir(path) else { continue };
            for file in entries.flatten() {
                count += 1;
                if count > 16384 {
                    return Ok(out + TRUNCATED);
                }
                let name = file.file_name();
                let Some(name) = name.to_str() else { continue };
                let child = file.path();
                if !name.starts_with('.')
                    && !matches!(name, "node_modules" | "target" | "vendor")
                    && private.permits(&child)
                {
                    stack.push(child);
                }
            }
            continue;
        }
        let relative = path.strip_prefix(root).map_err(|_| BLOCKED)?.to_string_lossy().replace('\\', "/");
        if filter.as_ref().is_some_and(|re| !re.is_match(&relative)) {
            continue;
        }
        if let Some(grep) = &grep {
            if meta.len() > FILE_LIMIT as u64 {
                continue;
            }
            bytes += meta.len();
            if bytes > 32 * 1024 * 1024 {
                return Ok(out + TRUNCATED);
            }
            let Ok(content) = read(&path) else { continue };
            for (i, line) in content.lines().enumerate().filter(|(_, line)| grep.is_match(line)) {
                if !append(&mut out, &format!("{relative}:{}: {line}", i + 1)) {
                    return Ok(out);
                }
                remaining -= 1;
                if remaining == 0 {
                    return Ok(out + TRUNCATED);
                }
            }
        } else {
            if !append(&mut out, &relative) {
                return Ok(out);
            }
            remaining -= 1;
            if remaining == 0 {
                return Ok(out + TRUNCATED);
            }
        }
    }
    if out.is_empty() {
        out.push_str("No matches found.");
    }
    Ok(out)
}

async fn shell(directory: &Path, command: &str) -> Result<String> {
    if command.trim().is_empty() || command.len() > 2048 || command.chars().any(char::is_control) {
        return Err("Expected a single-line command.".into());
    }
    #[cfg(windows)]
    let mut process = {
        let system = std::env::var_os("SystemRoot").ok_or("Missing SystemRoot.")?;
        let mut cmd = tokio::process::Command::new(PathBuf::from(system).join("System32/cmd.exe"));
        cmd.args(["/D", "/C", command]);
        cmd
    };
    #[cfg(unix)]
    let mut process = {
        let mut sh =
            tokio::process::Command::new(if cfg!(target_os = "android") { "/system/bin/sh" } else { "/bin/sh" });
        sh.args(["-c", command]);
        sh
    };
    process
        .current_dir(directory)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for name in [
        "PATH",
        "HOME",
        "LANG",
        "TMPDIR",
        "TMP",
        "TEMP",
        "PREFIX",
        "SystemRoot",
        "PATHEXT",
        "USERPROFILE",
        "LOCALAPPDATA",
    ] {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    let mut child = process.spawn().map_err(|_| "Could not start the command.")?;
    let stdout = child.stdout.take().ok_or(INVALID)?;
    let stderr = child.stderr.take().ok_or(INVALID)?;
    let (status, out, err) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::try_join!(child.wait(), capture(stdout), capture(stderr))
    })
    .await
    .map_err(|_| "Command timed out.")?
    .map_err(|_| "Command failed.")?;
    let mut output = format!("{status}\n{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err));
    output.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    if output.len() >= OUTPUT_LIMIT {
        output.truncate(output.floor_char_boundary(OUTPUT_LIMIT));
        output.push_str(TRUNCATED);
    }
    if status.success() { Ok(output) } else { Err(output) }
}

// Keep draining both pipes after the output budget is exhausted. Closing or
// ignoring a full pipe can deadlock a build process before it reaches exit.
async fn capture(mut pipe: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    let mut chunk = [0; 4096];
    let mut data = Vec::new();
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&chunk[..n.min(OUTPUT_LIMIT - data.len())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn large_output_is_drained_without_retention() {
        let bytes = vec![0; OUTPUT_LIMIT * 4];
        let mut pipe = bytes.as_slice();
        assert_eq!(capture(&mut pipe).await.unwrap().len(), OUTPUT_LIMIT);
        assert!(pipe.is_empty());
    }

    #[test]
    fn private_files_are_never_agent_targets() {
        let temp = opencode_util::temp::tempdir().unwrap();
        let home = temp.path();
        for name in [
            "opencode.json",
            "OpenCode.jsonc",
            ".opencode/commands/test.md",
            ".agentxcode/agentxcode.json",
            "agentxcode.jsonc",
            "native-credentials.json",
            "rust-sessions/secrets.json",
            "service.json",
            "service-local.json",
            ".local/share/opencode/log/session.txt",
            ".local/state/agentxcode/tui/history",
            ".config/opencode/config.json",
            ".config/agentxcode/config.json",
            ".cache/opencode/private",
        ] {
            let path = home.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            assert!(files(home, "write", &json!({"path":name, "content":"new"})).is_err(), "{name}");
            fs::write(&path, "private").unwrap();
            assert!(files(home, "read", &json!({"path":name})).is_err(), "{name}");
            assert!(files(home, "edit", &json!({"path":name, "oldString":"private", "newString":"new"})).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), "private");
        }
        assert!(files(&home.join(".local/share/opencode/log"), "list", &json!({})).is_err());
        assert_eq!(files(home, "grep", &json!({"pattern":"private"})).unwrap(), "No matches found.");
        assert_eq!(files(home, "glob", &json!({"pattern":"**/*"})).unwrap(), "No matches found.");
        assert!(!files(home, "list", &json!({})).unwrap().contains("credentials"));
        files(home, "write", &json!({"path":"ordinary.txt", "content":"yes"})).unwrap();
    }

    #[test]
    fn permission_arguments_are_unambiguous() {
        let tools = definitions("build");
        let read = tools.iter().find(|t| t["name"] == "read").unwrap();
        assert!(validate(read, &json!({"path":"src/main.rs","offset":1})).is_ok());
        for input in [
            json!({"path":"a","filePath":"b"}),
            json!({"path":"a","offset":"x"}),
            json!({"path":"a\u{1b}"}),
            json!({"path":"a\u{202e}b"}),
            json!({}),
        ] {
            assert!(validate(read, &input).is_err());
        }
    }
}
