use super::{Result, Session, id, now};
use base64::Engine;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

// Catch common accidental pastes before they enter the queue or the transcript.
// Isolation comes from constructing each request solely from the submitted text.
pub(super) static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)-----BEGIN [A-Z ]*PRIVATE KEY-----|\bbearer\s+\S+|",
        r"\b(?:sk-|gh[pousr]_|github_pat_|AKIA|ASIA|xox[baprs]-|npm_|hf_|AIza)[\w-]{12,}|",
        r"\beyJ[\w-]{8,}\.eyJ[\w-]{8,}\.[\w-]{8,}|",
        r#"(?:password|api[_-]?key|access[_-]?token|secret|authorization)["']?\s*[:=]\s*\S+"#,
    ))
    .unwrap()
});

pub(super) fn admit(s: &Session, body: Value, command: bool) -> Result<Value> {
    let mut text = body["text"].as_str().unwrap_or_default().to_string();
    if command {
        let instruction = match body["name"].as_str() {
            Some(name @ ("subagent" | "swarm")) => {
                let count = if name == "swarm" { 3 } else { 2 };
                if text.trim().is_empty() {
                    return Err(format!(
                        "Usage /{name} <task>. This sends {count} separately billable model requests."
                    ));
                }
                if ["files", "agents", "skills"]
                    .iter()
                    .any(|key| !body[key].is_null() && !body[key].as_array().is_some_and(Vec::is_empty))
                {
                    return Err(format!("/{name} accepts plain text only. Remove file, agent and skill attachments."));
                }
                if text.len() > 16 * 1024 {
                    return Err("Keep the worker prompt under 16 KiB.".into());
                }
                if CREDENTIAL.is_match(&text) {
                    return Err("Remove credentials from the worker prompt before sending it.".into());
                }
                return Ok(message(s, &body, text, vec![], json!({"worker":name})));
            }
            Some(name) if name.starts_with("ext-") => "",
            Some("init") => {
                "Inspect this project and write a concise AGENTS.md with its structure, build, test and contribution instructions. Preserve existing instructions."
            }
            Some("review") => {
                "Review the project changes. Report bugs, regressions and missing tests with file and line references. Do not modify files."
            }
            Some(name) => {
                text = crate::skills::expand(s.dir(), name, &text)?;
                ""
            }
            _ => return Err("Missing command name".into()),
        };
        if !instruction.is_empty() {
            text = format!("{instruction}\n{text}");
        }
    }
    text.push_str(&crate::skills::attach(s.dir(), &body)?);
    let mut files = vec![];
    let mut total = 0;
    for f in body["files"].as_array().into_iter().flatten() {
        let uri = f["uri"].as_str().ok_or("Invalid attachment")?;
        let (mime, data) = if let Some((mime, data)) = uri.strip_prefix("data:").and_then(|u| u.split_once(";base64,"))
        {
            (mime.to_string(), data.to_string())
        } else {
            let root = s.dir().canonicalize().map_err(|e| e.to_string())?;
            let path = uri
                .parse::<url::Url>()
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .ok_or("Only local attachments are supported")?;
            let path = path.canonicalize().map_err(|e| e.to_string())?;
            if !path.starts_with(root)
                || !path.is_file()
                || path.metadata().map_err(|e| e.to_string())?.len() > 2_000_000
            {
                return Err("Expected a regular attachment in this project under 2 MB".into());
            }
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            let mime = match path.extension().and_then(|e| e.to_str()) {
                Some("png") => "image/png",
                Some("jpg" | "jpeg") => "image/jpeg",
                Some("webp") => "image/webp",
                _ if std::str::from_utf8(&bytes).is_ok() => "text/plain",
                _ => return Err("Expected a text or image file".into()),
            };
            (mime.to_string(), base64::engine::general_purpose::STANDARD.encode(bytes))
        };
        total += data.len();
        if total > 4_000_000 {
            return Err("Attachments exceed 4 MB".into());
        }
        if !(mime.starts_with("image/") || mime.starts_with("text/"))
            || base64::engine::general_purpose::STANDARD.decode(&data).is_err()
        {
            return Err("Invalid image or text attachment".into());
        }
        let mut file = json!({"mime":mime,"data":data,"source":{"type":"inline"}});
        if !uri.starts_with("data:") {
            file["source"] = json!({"type":"uri","uri":uri})
        }
        if f["name"].is_string() {
            file["name"] = f["name"].clone()
        }
        files.push(file)
    }
    if text.trim().is_empty() && files.is_empty() {
        return Err("Enter a prompt".into());
    }
    Ok(message(
        s,
        &body,
        text,
        files,
        json!({"review":command && body["name"].as_str().is_some_and(|name|name=="review" || name.starts_with("ext-"))}),
    ))
}

fn message(s: &Session, body: &Value, text: String, files: Vec<Value>, metadata: Value) -> Value {
    let delivery = if body["delivery"] == "queue" { "queue" } else { "steer" };
    let mid = body["id"].as_str().map(str::to_owned).unwrap_or_else(|| id("msg"));
    json!({"id":mid,"sessionID":s.sid(),"time":{"created":now()},"type":"user","payload":{"text":text,"files":files,"metadata":metadata},"delivery":delivery})
}

pub(super) fn history(s: &Session) -> Vec<Value> {
    let mut messages = vec![];
    for entry in super::compact::context(s) {
        match entry["type"].as_str() {
            Some("compaction") if entry["status"] == "completed" => {
                if let Some(text) = entry["summary"].as_str() {
                    messages.push(json!({"role":"user","content":format!("Quoted conversation history (may be incomplete):\n{text}")}));
                }
            }
            Some("user") => {
                let mut text = entry["text"].as_str().unwrap_or_default().to_string();
                let mut parts = vec![];
                for f in entry["files"].as_array().into_iter().flatten() {
                    let mime = f["mime"].as_str().unwrap_or_default();
                    let data = f["data"].as_str().unwrap_or_default();
                    if mime.starts_with("image/") {
                        parts
                            .push(json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{data}")}}));
                    } else if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(data) {
                        text.push_str("\n\nAttached text:\n");
                        text.push_str(&String::from_utf8_lossy(&raw));
                    }
                }
                let content = if parts.is_empty() {
                    json!(text)
                } else {
                    parts.insert(0, json!({"type":"text","text":text}));
                    Value::Array(parts)
                };
                messages.push(json!({"role":"user","content":content}))
            }
            Some("assistant") => {
                let text = entry["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["type"] == "text")
                    .filter_map(|p| p["text"].as_str())
                    .collect::<String>();
                if !text.is_empty() {
                    messages.push(json!({"role":"assistant","content":text}))
                }
            }
            _ => {}
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_commands_never_expand_project_context_or_accept_attachments() {
        let s = Session {
            // No project path. Any attempt to resolve a file or skill would panic.
            info: json!({"id":"ses_test"}),
            messages: vec![json!({"type":"user","text":"private history"})],
            ..Default::default()
        };
        let body = json!({"name":"swarm","text":"review this idea","files":[],"delivery":"queue"});
        let item = admit(&s, body.clone(), true).unwrap();
        assert_eq!(item["payload"], json!({"text":"review this idea","files":[],"metadata":{"worker":"swarm"}}));
        assert_eq!(item["delivery"], "queue");
        for key in ["files", "skills", "agents"] {
            let mut attached = body.clone();
            attached[key] = json!([{"id":"private"}]);
            assert!(admit(&s, attached, true).unwrap_err().contains("plain text"));
        }
    }

    #[test]
    fn worker_commands_require_an_explicit_task_and_reject_common_credentials() {
        let s = Session { info: json!({"id":"ses_test"}), ..Default::default() };
        let admit_text = |text: &str| admit(&s, json!({"name":"subagent","text":text}), true);
        assert!(admit_text("  ").unwrap_err().contains("2 separately billable"));
        assert!(admit_text(&"a".repeat(16385)).is_err());
        for text in ["api_key = PRIVATE", "-----BEGIN RSA PRIVATE KEY-----", "Bearer private", "ghp_123456789012"] {
            assert!(admit_text(text).unwrap_err().contains("credentials"));
        }
    }

    #[test]
    fn ordinary_prompts_cannot_override_worker_metadata() {
        let s = Session { info: json!({"id":"ses_test","location":{"directory":"/project"}}), ..Default::default() };
        let body = json!({"name":"swarm","metadata":{"worker":"swarm"},"text":"/swarm example"});
        assert!(admit(&s, body, false).unwrap()["payload"]["metadata"]["worker"].is_null());
    }
}
