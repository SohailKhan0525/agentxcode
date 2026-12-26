//! Local Markdown only. Templates are plain text. No code fences, shell
//! substitutions, frontmatter, or paths supplied by a model run as commands.
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use opencode_local::paths::Paths;
use regex::Regex;
use serde_json::{Value, json};

type Entries = BTreeMap<String, Value>;
const MAX_FILE: u64 = 128 * 1024;
const MAX_TEXT: usize = 1024 * 1024;

pub fn list(dir: &Path) -> Result<Value, String> {
    Ok(Value::Array(scan(dir, true)?.into_values().collect()))
}

pub fn commands(dir: &Path) -> Result<Vec<Value>, String> {
    Ok(scan(dir, false)?
        .into_iter()
        .map(|(name, entry)| json!({"name":name,"description":entry["description"]}))
        .collect())
}

pub fn expand(dir: &Path, name: &str, args: &str) -> Result<String, String> {
    let entries = scan(dir, false)?;
    let template = entries.get(name).and_then(|v| v["content"].as_str()).ok_or("Unknown command")?;
    render(template, args)
}

pub fn attach(dir: &Path, body: &Value) -> Result<String, String> {
    let Some(skills) = body["skills"].as_array().filter(|items| !items.is_empty()) else { return Ok(String::new()) };
    if skills.len() > 32 {
        return Err("Select at most 32 skills".into());
    }
    let entries = scan(dir, true)?;
    let mut result = String::new();
    let mut seen = HashSet::new();
    for item in skills {
        let id = item["id"].as_str().ok_or("Invalid skill reference")?;
        if !seen.insert(id) {
            continue;
        }
        let content = entries.get(id).and_then(|entry| entry["content"].as_str()).ok_or("Unknown skill")?;
        result.push_str(&format!("\n\nSelected skill {id}\n{content}"));
        if result.len() > MAX_TEXT {
            return Err("Selected skills exceed 1 MiB".into());
        }
    }
    Ok(result)
}

fn scan(dir: &Path, skills: bool) -> Result<Entries, String> {
    let paths = Paths::from_env().map_err(|_| "Cannot find AgentXCode config")?;
    let mut roots = vec![paths.config];
    if skills {
        roots.push(paths.home.join(".agents"));
    }
    if !matches!(std::env::var("AGENTXCODE_DISABLE_PROJECT_CONFIG").as_deref(), Ok("true" | "1")) {
        for base in dir.ancestors() {
            roots.push(base.join(".agentxcode"));
            if skills {
                roots.push(base.join(".agents"));
            }
            if base.join(".git").exists() {
                break;
            }
        }
    }
    // Keep user-defined entries when a repository contains the same name.
    let mut entries = Entries::new();
    let mut remaining = MAX_TEXT;
    let mut budget = 2048;
    for root in roots {
        if !directory(&root) {
            continue;
        }
        for name in if skills { ["skills", "skill"] } else { ["commands", "command"] } {
            let base = root.join(name);
            let mut stack = vec![(base.clone(), 0)];
            while let Some((path, depth)) = stack.pop() {
                if budget == 0 || remaining == 0 {
                    return Ok(entries);
                }
                if !directory(&path) {
                    continue;
                }
                let Ok(children) = fs::read_dir(&path) else { continue };
                for item in children.flatten().take(budget) {
                    budget -= 1;
                    let path = item.path();
                    let Ok(kind) = item.file_type() else {
                        continue;
                    };
                    if kind.is_dir() && depth < 6 {
                        stack.push((path, depth + 1));
                        continue;
                    }
                    if !kind.is_file() || path.extension().is_none_or(|x| x != "md") {
                        continue;
                    }
                    let id = if skills && path.ends_with("SKILL.md") {
                        path.parent().and_then(Path::file_name).and_then(|name| name.to_str()).map(str::to_owned)
                    } else if skills && depth > 0 {
                        None
                    } else {
                        path.strip_prefix(&base)
                            .ok()
                            .and_then(Path::to_str)
                            .and_then(|s| s.strip_suffix(".md"))
                            .map(|s| s.replace('\\', "/"))
                    };
                    let Some(id) = id else { continue };
                    if id.is_empty()
                        || id.len() > 160
                        || !id.bytes().all(|c| c.is_ascii_alphanumeric() || b"_./-".contains(&c))
                        || (!skills && matches!(id.as_str(), "init" | "review" | "swarm" | "subagent" | "context"))
                        || entries.contains_key(&id)
                    {
                        continue;
                    }
                    let Ok(file) = fs::File::open(&path) else { continue };
                    let mut text = String::new();
                    let max = remaining.min(MAX_FILE as usize);
                    if file.take(max as u64 + 1).read_to_string(&mut text).is_err() || text.len() > max {
                        continue;
                    }
                    remaining -= text.len();
                    let Some(entry) = parse(&path, &id, &text) else { continue };
                    entries.insert(id, entry);
                }
            }
        }
    }
    Ok(entries)
}

fn directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.file_type().is_dir())
}

fn parse(path: &Path, id: &str, raw: &str) -> Option<Value> {
    let raw = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (meta, body) =
        if let Some(rest) = raw.strip_prefix("---\n") { rest.split_once("\n---\n")? } else { ("", raw.as_str()) };
    if body.trim().is_empty() || raw.contains('\0') {
        return None;
    }
    let field = |name: &str| {
        meta.lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| *key == name)
            .map(|(_, v)| v.trim().trim_matches(['\'', '"']))
            .filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
    };
    let mut result =
        json!({"id":id,"name":field("name").unwrap_or(id),"content":body.trim(),"autoinvoke":false,"path":path});
    if let Some(description) = field("description") {
        result["description"] = json!(description);
    }
    Some(result)
}

fn render(template: &str, args: &str) -> Result<String, String> {
    static PARAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$(ARGUMENTS|[1-9][0-9]*)").unwrap());
    static ARGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\[image\s+\d+\]|"[^"]*"|'[^']*'|[^\s"']+"#).unwrap());
    let last = PARAM.captures_iter(template).filter_map(|m| m[1].parse::<usize>().ok()).max();
    let words = if last.is_some() {
        ARGS.find_iter(args).map(|m| m.as_str().trim_matches(['\'', '"'])).take(4097).collect::<Vec<_>>()
    } else {
        vec![]
    };
    if words.len() > 4096 || args.len() > MAX_TEXT {
        return Err("Too many command arguments".into());
    }
    let mut out = String::new();
    let mut offset = 0;
    for m in PARAM.captures_iter(template) {
        let token = m.get(0).unwrap();
        out.push_str(&template[offset..token.start()]);
        if &m[1] == "ARGUMENTS" {
            out.push_str(args);
        } else if let Ok(i) = m[1].parse::<usize>()
            && i <= words.len()
        {
            if Some(i) == last {
                out.push_str(&words[i - 1..].join(" "));
            } else {
                out.push_str(words[i - 1]);
            }
        }
        if out.len() > MAX_TEXT {
            return Err("Expanded command exceeds 1 MiB".into());
        }
        offset = token.end();
    }
    out.push_str(&template[offset..]);
    if offset == 0 && !args.trim().is_empty() {
        out.push_str("\n\n");
        out.push_str(args);
    }
    if out.len() > MAX_TEXT {
        return Err("Expanded command exceeds 1 MiB".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_util::temp::tempdir;
    #[test]
    fn user_selects_each_document_and_shell_syntax_is_inert() {
        let root = tempdir().unwrap();
        let dir = root.path();
        fs::create_dir(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join(".agentxcode/commands/native")).unwrap();
        fs::create_dir_all(dir.join(".opencode/commands")).unwrap();
        fs::create_dir_all(dir.join(".opencode/skills")).unwrap();
        fs::write(dir.join(".opencode/commands/other-app-x.md"), "not ours").unwrap();
        fs::write(dir.join(".opencode/skills/other-app-x.md"), "not ours").unwrap();
        assert!(expand(dir, "other-app-x", "").is_err());
        assert!(attach(dir, &json!({"skills":[{"id":"other-app-x"}]})).is_err());
        fs::create_dir_all(dir.join(".agents/skills/fixture-x")).unwrap();
        fs::write(
            dir.join(".agentxcode/commands/native/demo.md"),
            "---\ndescription: Check\n---\nCheck $1 against $2 !`echo test`",
        )
        .unwrap();
        fs::write(dir.join(".agents/skills/fixture-x/SKILL.md"), "---\r\nname: 'Example'\r\n---\r\nOnly when selected")
            .unwrap();
        assert!(commands(dir).unwrap().iter().any(|v| v["name"] == "native/demo" && v["description"] == "Check"));
        assert_eq!(
            expand(dir, "native/demo", "'one two' three four").unwrap(),
            "Check one two against three four !`echo test`"
        );
        assert_eq!(render("$ARGUMENTS", "$1").unwrap(), "$1");
        assert_eq!(render("Task", "more").unwrap(), "Task\n\nmore");
        assert!(attach(dir, &json!({})).unwrap().is_empty());
        let listed = list(dir).unwrap();
        let selected = listed.as_array().unwrap().iter().find(|s| s["id"] == "fixture-x").unwrap();
        assert_eq!(selected["name"], "Example");
        assert_eq!(selected["autoinvoke"], false);
        assert!(attach(dir, &json!({"skills":[{"id":"fixture-x"}]})).unwrap().contains("Only when selected"));
        assert!(attach(dir, &json!({"skills":[{"id":"../escape"}]})).is_err());
        #[cfg(feature = "wire-tests")]
        serde_json::from_value::<opencode_api_types::SkillInfo>(selected.clone()).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn ignores_symlinked_command_sources() {
        let root = tempdir().unwrap();
        let dir = root.path();
        fs::create_dir(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join(".agentxcode/commands")).unwrap();
        fs::write(dir.join("other.md"), "hidden").unwrap();
        std::os::unix::fs::symlink(dir.join("other.md"), dir.join(".agentxcode/commands/private-x.md")).unwrap();
        assert!(expand(dir, "private-x", "").is_err());
    }
}
