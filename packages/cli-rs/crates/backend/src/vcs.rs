//! Read-only Git comparisons used by the worktree review dialog.
use crate::inference::tools::snapshot_target;
use crate::service::{Query, Result};
use crate::worktree::git;
use serde_json::{Value, json};
use std::path::Path;
use tokio::io::AsyncReadExt;

const INVALID: &str = "Select a branch in this repository.";
const LIMIT: usize = 1000;

fn oid(raw: &[u8]) -> Result<&str> {
    let s = std::str::from_utf8(raw).map_err(|_| INVALID)?.trim();
    if !matches!(s.len(), 40 | 64) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(INVALID.into());
    }
    Ok(s)
}

struct Branch {
    name: String,
    commit: String,
}

async fn branches(root: &Path) -> Result<Vec<Branch>> {
    let raw =
        git(root, &["for-each-ref", "--format=%(refname:short) %(objectname) %(symref)", "refs/heads", "refs/remotes"])
            .await?;
    Ok(raw
        .split(|b| *b == b'\n')
        .filter_map(|row| {
            let (name, rest) = std::str::from_utf8(row).ok()?.split_once(' ')?;
            let commit = oid(rest.strip_suffix(' ')?.as_bytes()).ok()?;
            Some(Branch { name: name.to_owned(), commit: commit.to_owned() })
        })
        .collect())
}

async fn default<'a>(root: &Path, refs: &'a [Branch]) -> Option<&'a Branch> {
    let raw = git(root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]).await.unwrap_or_default();
    let remote = std::str::from_utf8(&raw).unwrap_or_default().trim();
    [remote, "main", "master", "trunk", "origin/main", "origin/master"]
        .into_iter()
        .find_map(|s| refs.iter().find(|r| r.name == s))
}

pub(crate) async fn read(dir: &Path, op: &str, q: &Query) -> Result<Value> {
    let project = crate::routes::project(dir);
    let root = Path::new(project["directory"].as_str().ok_or(INVALID)?);
    if crate::worktree::vcs(root).await?["provider"] != "git" {
        return Ok(if op == "base" { Value::Null } else { json!([]) });
    }
    if op == "diff" {
        return diff(root, q).await;
    }
    let refs = branches(root).await?;
    if op == "base" {
        return Ok(default(root, &refs)
            .await
            .map_or(Value::Null, |r| json!({"name":r.name,"ref":r.name,"source":"default"})));
    }
    let search = q.get("search").map(|s| s.to_lowercase()).unwrap_or_default();
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(LIMIT).min(LIMIT);
    Ok(Value::Array(
        refs.into_iter()
            .filter(|r| r.name.to_lowercase().contains(&search))
            .take(limit)
            .map(|r| Value::String(r.name))
            .collect(),
    ))
}

async fn diff(root: &Path, q: &Query) -> Result<Value> {
    let mode = q.get("mode").map_or("working", String::as_str);
    let context = q.get("context").and_then(|v| v.parse::<u16>().ok()).unwrap_or(3).min(1000);
    let unified = format!("--unified={context}");
    let mut args = vec![
        "diff",
        "--raw",
        "-z",
        "--patch",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        "--no-renames",
        "--no-color",
        &unified,
    ];
    let merge;
    match mode {
        "working" => {
            if git(root, &["rev-parse", "--verify", "HEAD"]).await.is_ok() {
                args.push("HEAD");
            } else {
                // Compare staged and unstaged files to the empty tree before the first commit.
                merge = git(root, &["hash-object", "-t", "tree", "--stdin"]).await?;
                args.push(oid(&merge)?);
            }
        }
        "committed" | "branch" => {
            let refs = branches(root).await?;
            let base = match q.get("base").filter(|s| !s.is_empty()) {
                Some(name) => refs.iter().find(|r| &r.name == name),
                None => default(root, &refs).await,
            }
            .ok_or(INVALID)?;
            merge = git(root, &["merge-base", "HEAD", &base.commit]).await?;
            args.push(oid(&merge)?);
            if mode == "committed" {
                args.push("HEAD");
            }
        }
        _ => return Err(INVALID.into()),
    }
    args.push("--");
    let raw = git(root, &args).await?;
    let mut files = tracked(root, &raw)?;
    if mode != "committed" {
        let mut ls = vec!["ls-files", "-z", "--others", "--exclude-standard"];
        if q.get("untracked").is_some_and(|v| v == "folders") {
            ls.extend(["--directory", "--no-empty-directory"]);
        }
        let names = git(root, &ls).await?;
        let mut budget = 1024 * 1024;
        for b in names.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            if files.len() >= LIMIT {
                return Err("Too many changes. Narrow the comparison in Git.".into());
            }
            let Ok(file) = std::str::from_utf8(b) else { continue };
            if file.chars().any(char::is_control) {
                continue;
            }
            let Ok(target) = snapshot_target(root, file) else { continue };
            let mut item = json!({"file":file,"status":"added","additions":0,"deletions":0,"patch":"","more":true});
            if budget > 0
                && target.is_file()
                && let Ok(handle) = tokio::fs::File::open(target).await
            {
                let mut data = Vec::new();
                let cap = budget.min(128 * 1024);
                if handle.take(cap + 1).read_to_end(&mut data).await.is_ok()
                    && data.len() as u64 <= cap
                    && !data.contains(&0)
                    && let Ok(text) = std::str::from_utf8(&data)
                {
                    budget -= data.len() as u64;
                    let count = text.lines().count();
                    let mut patch = format!("--- /dev/null\n+++ b/{file}\n@@ -0,0 +1,{count} @@\n");
                    for line in text.lines() {
                        patch.push('+');
                        patch.push_str(line);
                        patch.push('\n');
                    }
                    item["patch"] = Value::String(patch);
                    item["additions"] = json!(count);
                    item["more"] = json!(false);
                }
            }
            files.push(item);
        }
    }
    Ok(Value::Array(files))
}

// --raw -z and --patch in one invocation keep paths and changes in sync.
// Never extract a filesystem path from quoted, space-separated patch headers.
fn tracked(root: &Path, raw: &[u8]) -> Result<Vec<Value>> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let err = "Cannot read this diff. Review conflicts and large changes with Git.";
    let end = raw.windows(2).position(|s| s == [0, 0]).ok_or(err)?;
    let mut fields = raw[..end].split(|b| *b == 0);
    let patches = String::from_utf8_lossy(&raw[end + 2..]);
    let mut files = Vec::new();
    for part in patches.split("\ndiff --git ").take(LIMIT + 1) {
        let header = fields.next().ok_or(err)?;
        let file = fields.next().ok_or(err)?;
        let status = match header.last() {
            Some(b'A') => "added",
            Some(b'D') => "deleted",
            _ => "modified",
        };
        let Ok(file) = std::str::from_utf8(file) else { continue };
        if file.chars().any(char::is_control) || snapshot_target(root, file).is_err() {
            continue;
        }
        let patch = if part.starts_with("diff --git ") { part.to_string() } else { format!("diff --git {part}") };
        let (mut additions, mut deletions) = (0, 0);
        for line in patch.lines().skip_while(|l| !l.starts_with("@@ ")) {
            match line.as_bytes().first() {
                Some(b'+') => additions += 1,
                Some(b'-') => deletions += 1,
                _ => (),
            }
        }
        files.push(json!({"file":file,"status":status,"patch":patch,"additions":additions,"deletions":deletions}));
    }
    if fields.next().is_some() || files.len() > LIMIT {
        return Err(err.into());
    }
    Ok(files)
}

// The diff viewer requests image bytes separately. Accept only local working
// tree images, using the same private-path and link checks as text diffs.
pub(crate) async fn preview(cwd: &Path, q: &Query, encoded: &str) -> Option<Vec<u8>> {
    let dir = q.get("location[directory]").map(Path::new).unwrap_or(cwd);
    if encoded.len() > 12288 || !dir.is_absolute() {
        return None;
    }
    let project = crate::routes::project(dir);
    let root = Path::new(project["directory"].as_str()?);
    if crate::worktree::vcs(root).await.ok()?["provider"] != "git" {
        return None;
    }
    let escaped = format!("path={}", encoded.replace('+', "%2B").replace('&', "%26"));
    let name = url::form_urlencoded::parse(escaped.as_bytes()).next()?.1;
    let target = snapshot_target(root, &name).ok()?;
    let suffix = target.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(suffix.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") || !target.is_file() {
        return None;
    }
    const CAP: u64 = 4 * 1024 * 1024;
    let mut data = Vec::new();
    tokio::fs::File::open(target).await.ok()?.take(CAP + 1).read_to_end(&mut data).await.ok()?;
    let image = data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(b"\xff\xd8\xff")
        || data.starts_with(b"GIF87a")
        || data.starts_with(b"GIF89a")
        || (data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"));
    (image && data.len() as u64 <= CAP).then_some(data)
}
