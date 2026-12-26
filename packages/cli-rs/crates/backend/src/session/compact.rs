//! Keep the transcript intact while reducing the context sent to the next model.
//! The digest is local and extractive: no billable requests or tool executions.
use super::{App, Result, Session, Value, data, id, input::CREDENTIAL, json, now};

const SUMMARY_BYTES: usize = 8 * 1024;
const ENTRY_BYTES: usize = 1024;
const OMITTED: &str = "[credential-like text omitted]";

pub(super) fn context(s: &Session) -> &[Value] {
    let visible = &s.messages[..s.revert_index().unwrap_or(s.messages.len())];
    let first = visible.iter().rposition(|m| m["type"] == "compaction" && m["status"] == "completed");
    &visible[first.unwrap_or(0)..]
}

fn length(m: &Value) -> usize {
    let bytes = |v: &Value| v.as_str().map_or(0, str::len);
    let files = m["files"].as_array().into_iter().flatten().map(|f| bytes(&f["data"])).sum::<usize>();
    let text = m["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["type"] == "text")
        .map(|p| bytes(&p["text"]))
        .sum::<usize>();
    files + text + bytes(&m["text"]) + bytes(&m["summary"])
}

fn excerpt(text: &str) -> String {
    if CREDENTIAL.is_match(text) {
        return OMITTED.into();
    }
    let mut out = String::new();
    for part in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if out.len() + part.len() > ENTRY_BYTES {
            let n = part.floor_char_boundary(ENTRY_BYTES - out.len());
            out.push_str(&part[..n]);
            out.push('…');
            break;
        }
        out.push_str(part);
        if out.len() == ENTRY_BYTES {
            break;
        }
    }
    out
}

fn summarize(messages: &[Value]) -> String {
    let mut summary =
        String::from("Local excerpts of earlier turns. Attachments, reasoning and tool output omitted.\n");
    // Keep the initial goal even if the most recent exchanges consume the budget.
    let goal = messages.iter().position(|m| m["type"] == "user");
    if let Some(i) = goal {
        summary.push_str("Initial request — ");
        summary.push_str(&excerpt(messages[i]["text"].as_str().unwrap_or("")));
        summary.push('\n');
    }
    let mut recent = Vec::new();
    let mut left = SUMMARY_BYTES - summary.len();
    for (i, message) in messages.iter().enumerate().rev() {
        if Some(i) == goal {
            break;
        }
        let (role, text) = match message["type"].as_str() {
            Some("user") => ("User", excerpt(message["text"].as_str().unwrap_or(""))),
            Some("assistant") => {
                let mut parts = String::new();
                for p in message["content"].as_array().into_iter().flatten().filter(|p| p["type"] == "text") {
                    let Some(text) = p["text"].as_str() else { continue };
                    if !parts.is_empty() {
                        parts.push(' ');
                    }
                    parts.push_str(&excerpt(text));
                    if parts.len() >= ENTRY_BYTES {
                        break;
                    }
                }
                ("Assistant", excerpt(&parts))
            }
            _ => continue,
        };
        if text.is_empty() {
            continue;
        }
        let line = format!("{role} — {text}\n");
        if line.len() > left {
            break;
        }
        left -= line.len();
        recent.push(line);
    }
    for line in recent.into_iter().rev() {
        summary.push_str(&line);
    }
    summary
}

fn item(s: &Session, body: &Value) -> Value {
    let delivery = if body["delivery"] == "queue" { "queue" } else { "steer" };
    let mid = body["id"].as_str().map(str::to_owned).unwrap_or_else(|| id("msg"));
    json!({"type":"compaction","id":mid,"sessionID":s.sid(),"payload":{},"time":{"created":now()},"delivery":delivery})
}

pub(super) fn request(s: &mut Session, app: &App, body: &Value, busy: bool) -> Result<Value> {
    if s.revert_index().is_some() {
        return Err("Redo or send a new message before compacting this session.".into());
    }
    if let Some(row) = s.inbox.iter().find(|m| m["type"] == "compaction") {
        return data(row.clone());
    }
    let row = item(s, body);
    let mid = row["id"].as_str().unwrap();
    if mid.is_empty() || mid.len() > 256 || mid.chars().any(char::is_control) {
        return Err("Invalid compaction ID".into());
    }
    if let Some(existing) = s.messages.iter().chain(&s.inbox).find(|m| m["id"] == mid) {
        return if existing["type"] == "compaction" { data(row) } else { Err("Message ID already in use".into()) };
    }
    if busy {
        s.enqueue(app, row.clone())?;
    } else {
        if s.messages.is_empty() {
            return Err("The session is empty.".into());
        }
        run(s, app, &row, "manual")?;
    }
    data(row)
}

pub(super) fn automatic(s: &mut Session, app: &App) -> Result<()> {
    let Some(limit) = std::env::var("AGENTXCODE_AUTO_COMPACT_BYTES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n >= 16 * 1024)
    else {
        return Ok(());
    };
    if context(s).iter().map(length).sum::<usize>() >= limit {
        run(s, app, &item(s, &Value::Null), "auto")?;
    }
    Ok(())
}

pub(super) fn run(s: &mut Session, app: &App, item: &Value, reason: &str) -> Result<()> {
    let created = now();
    let summary = summarize(&s.messages);
    let entry = json!({"id":item["id"],"type":"compaction","status":"completed","reason":reason,
        "time":{"created":created},"summary":summary});
    s.messages.push(entry);
    s.info["time"]["updated"] = json!(created);
    // Make the new boundary durable before the UI gives up its pending item.
    s.seq += 2;
    s.store(app)?;
    s.seq -= 2;
    s.emit(app, "compaction.started", json!({"inputID":item["id"],"reason":reason}));
    s.emit(app, "compaction.ended", json!({"reason":reason,"text":summary}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::input;

    #[test]
    fn digest_is_bounded_omits_tools_attachments_and_secrets_and_keeps_the_goal() {
        let mut msgs =
            vec![json!({"type":"user","text":"Build the original feature", "files":[{"data":"FILE_MARKER"}]})];
        for _ in 0..20 {
            msgs.push(json!({"type":"user","text":"🦀".repeat(1000)}));
        }
        msgs.push(json!({"type":"user","text":"api_key=SECRET_MARKER"}));
        msgs.push(json!({"type":"assistant","content":[{"type":"reasoning","text":"REASONING_MARKER"},
            {"type":"tool","name":"read","text":"TOOL_MARKER"},{"type":"text","text":"Latest result"}]}));
        let summary = summarize(&msgs);
        assert!(summary.contains("Build the original feature") && summary.contains("Latest result"));
        assert!(summary.contains(OMITTED) && !summary.contains("_MARKER"));
        assert!(summary.len() <= SUMMARY_BYTES);
    }

    #[test]
    fn compact_only_limits_context_and_undo_restores_the_old_context() {
        let mut s = Session {
            info: json!({}),
            messages: vec![
                json!({"type":"user","id":"first","text":"original"}),
                json!({"type":"compaction","id":"boundary","status":"completed","summary":"digest"}),
                json!({"type":"user","id":"last","text":"next turn"}),
            ],
            ..Default::default()
        };
        assert_eq!(s.messages.len(), 3);
        let history = input::history(&s);
        assert_eq!(history.len(), 2);
        assert!(history[0]["content"].as_str().unwrap().contains("digest"));
        assert_eq!(history[1]["content"], "next turn");
        assert!(!serde_json::to_string(&history).unwrap().contains("original"));
        s.info["revert"] = json!({"messageID":"boundary"});
        assert_eq!(input::history(&s), [json!({"role":"user","content":"original"})]);
    }
}
