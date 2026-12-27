//! Routes used by the terminal and one-shot CLI.
use crate::providers::Providers;
use crate::service::{App, Query, Result, VERSION, now};
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};

pub fn project(dir: &Path) -> Value {
    // A run uses the resolved working directory, but a later listing may
    // supply the original spelling (notably Windows 8.3 names). Resolve
    // before finding a repository or hashing a standalone project.
    let canonical = opencode_util::path::realpath(dir);
    let dir = canonical.as_deref().unwrap_or(dir);
    let root = dir.ancestors().find(|p| p.join(".git").exists()).unwrap_or(dir);
    crate::worktree::project(root)
}

fn agents() -> Vec<Value> {
    [
        ("build", "Build", "Use approved tools to work on the project."),
        ("plan", "Plan", "Explore the project with read-only tools and propose a plan."),
    ]
    .iter()
    .map(|(id, name, description)| {
        json!({"id":id,"name":name,"mode":"primary","hidden":false,"description":description,
        "permissions":[{"action":"*","resource":"*","effect":"ask"}],"request":{"settings":{},"headers":{},"body":{}}})
    })
    .collect()
}

fn files(dir: &Path, q: &Query, find: bool) -> Result<Value> {
    let root = dir.canonicalize().map_err(|e| e.to_string())?;
    let start = root.join(q.get("path").map_or("", String::as_str)).canonicalize().map_err(|e| e.to_string())?;
    if !start.starts_with(&root) {
        return Err("Path is outside the project".into());
    }
    let mut stack = vec![start];
    let needle = q.get("query").map(|s| s.to_lowercase()).unwrap_or_default();
    let limit = q.get("limit").and_then(|v| v.parse::<usize>().ok()).unwrap_or(if find { 80 } else { 500 }).min(2000);
    let mut matches = vec![];
    let mut budget = 20000;
    while let Some(path) = stack.pop() {
        let Ok(entries) = fs::read_dir(path) else { continue };
        for entry in entries.flatten() {
            if matches.len() >= limit || budget == 0 {
                return Ok(json!(matches));
            }
            budget -= 1;
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            let mut relative = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            let ty = if kind.is_dir() {
                if find && !matches!(entry.file_name().to_str(), Some(".git" | "node_modules" | "target")) {
                    stack.push(path)
                }
                relative.push('/');
                "directory"
            } else {
                "file"
            };
            if find
                && (!relative.to_lowercase().contains(&needle) || q.get("type").is_some_and(|v| v != ty && v != "all"))
            {
                continue;
            }
            matches.push(json!({"type":ty,"path":relative}))
        }
    }
    matches.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(json!(matches))
}

pub async fn dispatch(app: &Arc<App>, method: &str, path: &str, q: &Query, body: Value) -> Result<Value> {
    let dir = q
        .get("location[directory]")
        .map(String::as_str)
        .or_else(|| body["location"]["directory"].as_str())
        .map(Path::new)
        .unwrap_or(&app.cwd);
    if !dir.is_absolute() {
        return Err("Expected an absolute local directory".into());
    }
    let location = json!({"directory":dir});
    let located = |data: Value| Ok(json!({"location":location,"data":data}));
    let parts = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
    match (method, parts.as_slice()) {
        ("GET", ["api", "info"]) => Ok(
            json!({"version":VERSION,"pid":std::process::id(),"hostname":"localhost","urls":[app.url],"paths":{"tmp":app.paths.tmp},"capabilities":{"persistentPty":crate::terminal::enabled()}}),
        ),
        ("GET", ["api", "location"]) => Ok(json!({"directory":dir,"project":project(dir)})),
        ("GET", ["api", "project"]) => {
            let mut p = project(dir);
            p["time"] = json!({"created":now(),"updated":now(),"active":now()});
            p["sandboxes"] = json!([]);
            Ok(json!([p]))
        }
        ("GET", ["api", "config"]) => crate::providers::config_entries(dir, &app.paths.config),
        ("GET", ["api", "agent"]) => located(json!(agents())),
        ("GET", ["api", "agent", key]) => {
            located(agents().into_iter().find(|a| a["id"] == *key).ok_or("Unknown agent")?)
        }
        ("GET", ["api", "plugin"]) => located(crate::plugins::list(&app.paths.config)),
        ("GET", ["api", "skill"]) => located(crate::skills::list(dir)?),
        ("GET", ["api", "command"]) => {
            let mut entries = vec![
                json!({"name":"init","description":"Create a project guide in AGENTS.md"}),
                json!({"name":"review","description":"Review project changes"}),
                json!({"name":"automation","description":"Draft a billed session prompt, then enable in /automations. /automation every 1h | prompt"}),
                json!({"name":"subagent","description":"2 separately billed requests to plan and review your text only"}),
                json!({"name":"swarm","description":"3 separately billed requests to compare plans, risks and tests for your text only"}),
            ];
            entries.extend(crate::plugins::commands(&app.paths.config));
            entries.extend(
                crate::skills::commands(dir)?.into_iter().filter(|c| {
                    !c["name"].as_str().is_some_and(|name| name.starts_with("ext-") || name == "automation")
                }),
            );
            located(Value::Array(entries))
        }
        ("GET", ["api", "fs", op @ ("list" | "find")]) => located(files(dir, q, *op == "find")?),
        ("GET", ["api", "vcs"]) => located(crate::worktree::vcs(dir).await?),
        ("GET", ["api", "vcs", op @ ("base" | "branch" | "diff")]) => located(crate::vcs::read(dir, op, q).await?),
        (_, ["api", "worktree", ..]) | ("GET", ["api", "vcs", "status"]) => {
            crate::worktree::route(app, method, &parts, q, &body, dir).await
        }
        ("GET", ["api", "experimental", "flag"]) => located(json!({})),
        (_, ["api", "experimental", "automation", rest @ ..]) => {
            crate::automation::route(app, method, rest, q, body).await
        }
        ("POST", ["api", "session", sid, "command"]) if body["name"] == "automation" => {
            crate::automation::command(app, sid, &body).await
        }
        #[cfg(unix)]
        (_, ["api", "experimental", "session", _, "terminal", ..] | ["api", "experimental", "persistent-pty", ..]) => {
            crate::terminal::route(app, method, &parts, &body)
        }
        ("GET", ["api", "permission", "request"]) => located(app.sessions.pending(None, Some(&location))),
        ("GET", ["api", "permission", "saved"]) => Ok(json!({"data":[]})),
        (_, ["api", "experimental", "job", ..] | ["api", "shell", ..]) | ("POST", ["api", "session", _, "shell"]) => {
            crate::jobs::route(app, method, &parts, q, &body, dir)
        }
        ("GET", ["api", "mcp"]) => located(crate::mcp::list(dir).await?),
        ("POST", ["api", "experimental", "mcp", name, op @ ("connect" | "disconnect")]) => {
            let result = crate::mcp::toggle(dir, name, *op == "connect").await?;
            app.changed("mcp.status.changed", &location, json!({"server":name}));
            Ok(result)
        }
        ("GET", ["api", "form" | "reference"]) => located(json!([])),
        ("GET", ["api", "mcp", "resource"]) => located(json!({"resources":[],"templates":[]})),
        ("GET", ["api", "experimental", "migration", "v1"]) => Ok(json!({"status":"completed"})),
        ("POST", ["api", "location", "reload"]) => {
            for event in
                ["integration.updated", "provider.updated", "model.updated", "agent.updated", "command.updated"]
            {
                app.changed(event, &location, json!({}));
            }
            Ok(Value::Null)
        }
        (_, ["api", "integration", "openai", "connect", "oauth", rest @ ..]) => {
            return crate::signin::route(app, method, rest, &body, &location).await;
        }
        ("DELETE", ["api", "credential", crate::plan::CREDENTIAL]) => {
            let result = crate::chatgpt::logout(&app.paths.data).await;
            crate::plan::forget(&app.paths.data);
            for event in ["integration.updated", "provider.updated", "model.updated"] {
                app.changed(event, &location, json!({}));
            }
            result.map(|()| Value::Null)
        }
        (_, ["api", "model" | "provider" | "integration" | "credential", ..]) => {
            let providers = if method == "GET" && matches!(path, "/api/model" | "/api/model/default") {
                Providers::verified(dir, &app.paths.data).await?
            } else {
                Providers::load(dir, &app.paths.data)?
            };
            let v = providers.handle(method, path, &body, &location)?;
            if method != "GET" {
                for event in ["integration.updated", "provider.updated", "model.updated"] {
                    app.changed(event, &location, json!({}));
                }
            }
            Ok(v)
        }
        ("POST", ["api", "session", sid, "command"])
            if body["name"].as_str().is_some_and(|n| n.starts_with("ext-")) =>
        {
            app.sessions.directory(sid)?;
            let text = crate::plugins::expand(&app.paths.config, &body).await?;
            let mut request = body;
            request["text"] = json!(text);
            crate::session::route(app, method, &[sid, "command"], q, request, location).await
        }
        (_, ["api", "session", rest @ ..]) | (_, ["api", "experimental", "session", rest @ ..]) => {
            crate::session::route(app, method, rest, q, body, location).await
        }
        _ => Err(format!("Unknown endpoint {method} {path} on the Rust backend")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_and_project_queries_share_one_directory_identity() {
        let tmp = std::env::temp_dir().join(crate::service::id("project"));
        let project_dir = tmp.join("Long Project Name");
        let child = project_dir.join("child");
        let other = tmp.join("other");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir(&other).unwrap();
        let original = project(&project_dir);
        assert_eq!(project(&child.join("..")), original);
        assert_ne!(project(&other)["id"], original["id"]);
        #[cfg(windows)]
        {
            assert_eq!(project(&project_dir.canonicalize().unwrap()), original);
            let lower = tmp.join("long project name");
            if lower.is_dir() {
                assert_eq!(project(&lower), original);
            }
        }
        fs::create_dir(project_dir.join(".git")).unwrap();
        assert_eq!(project(&child), original);
        fs::remove_dir_all(tmp).unwrap();
    }
}
