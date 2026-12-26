//! Version 5 JSON transfers. Never open or migrate a user's existing SQLite
//! database. A restored transcript has no pending work or permission grants.
use super::{App, Path, Result, Session, VERSION, Value, data, fs, json, now, project, tokens, valid};
use std::collections::HashSet;

pub(super) fn import(app: &App, body: Value, location: Value) -> Result<Value> {
    let mut session = decode(body, location)?;
    let sid = session.sid();
    let _writer = app.sessions.writer(sid)?;
    let destination = app.sessions.dir.join(format!("{sid}.json"));
    match fs::symlink_metadata(destination) {
        Ok(_) => return Err("Session already exists".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("Cannot check the destination session".into()),
    }
    // Reserve the creation event before writing. Only notify other clients
    // after the complete session has reached disk.
    session.store(app)?;
    let mut created = session.info.clone();
    created["version"] = json!(VERSION);
    created["slug"] = json!(sid);
    session.seq -= 1;
    session.emit(app, "created", created);
    data(session.info)
}

fn decode(mut body: Value, location: Value) -> Result<Session> {
    let dir = Path::new(location["directory"].as_str().ok_or("Missing import directory")?);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err("Select an existing local destination directory".into());
    }
    let src = &body["info"];
    let sid = src["id"].as_str().filter(|v| valid(v)).ok_or("Invalid imported session ID")?;
    let created = src["time"]["created"].as_u64().ok_or("Missing session creation time")?;
    let mut info = json!({
        "id":sid,
        "projectID":project(dir)["id"],
        "location":{"directory":dir},
        "agent":if src["agent"]=="plan" {"plan"} else {"build"},
        "time":{"created":created,"updated":now()},
        "cost":src["cost"].as_f64().unwrap_or_default(),
        "tokens":tokens(0,0)
    });
    for path in ["/input", "/output", "/reasoning", "/cache/read", "/cache/write"] {
        if let Some(count) = src["tokens"].pointer(path).and_then(Value::as_u64) {
            *info["tokens"].pointer_mut(path).unwrap() = json!(count);
        }
    }
    if let Some(value) = src["title"].as_str() {
        info["title"] = json!(value);
    }
    if let Some(archived) = src["time"]["archived"].as_u64() {
        info["time"]["archived"] = json!(archived);
    }
    if model(&src["model"])
        && !src["model"]["providerID"].as_str().is_some_and(opencode_local::model_pref::is_hosted_provider)
    {
        info["model"] = src["model"].clone();
    }
    let Value::Array(mut messages) = body.get_mut("messages").ok_or("Missing messages")?.take() else {
        return Err("Expected a list of messages".into());
    };
    messages.retain(settled);
    let mut ids = HashSet::new();
    for item in &messages {
        let id = item["id"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256 && !v.chars().any(char::is_control))
            .ok_or("Invalid imported message ID")?;
        if !ids.insert(id) {
            return Err("Duplicate message ID in session".into());
        }
        let valid = match item["type"].as_str() {
            Some("user" | "synthetic" | "system") => item["text"].is_string(),
            Some("assistant") => item["agent"].is_string() && model(&item["model"]) && item["content"].is_array(),
            Some(_) => true, // Other v5 entries remain historical. Nothing queues a tool, shell, or job.
            None => false,
        };
        if !valid || !item["time"]["created"].is_number() {
            return Err("Invalid imported message".into());
        }
    }
    Ok(Session { info, seq: messages.len() as u64 + 1, messages, ..Default::default() })
}

fn model(v: &Value) -> bool {
    v["providerID"].is_string() && v["id"].is_string() && (v["variant"].is_null() || v["variant"].is_string())
}

fn settled(item: &Value) -> bool {
    match item["type"].as_str() {
        Some("assistant") => item["time"]["completed"].is_number(),
        Some("shell" | "compaction") => item["status"] != "running",
        _ => true,
    }
}

pub(super) fn export(mut s: Session, sanitize: bool) -> Result<Value> {
    s.messages.retain(settled);
    if sanitize {
        // Allow-list output instead of trying to find secrets in plugin data,
        // tool arguments, attachments, model responses, or error objects.
        s.info = json!({
            "id":"ses_redacted","projectID":"redacted","title":"[redacted]",
            "location":{"directory":"/redacted"},"time":{"created":0,"updated":0},
            "cost":0,"tokens":tokens(0,0)
        });
        for (i, item) in s.messages.iter_mut().enumerate() {
            let id = format!("msg_redacted_{i}");
            *item = match item["type"].as_str() {
                Some("assistant") => json!({
                    "type":"assistant","id":id,"agent":"build",
                    "model":{"id":"redacted","providerID":"redacted"},
                    "time":{"created":i,"completed":i},
                    "content":[{"type":"text","text":"[redacted]"}],
                }),
                Some("user") => json!({"type":"user","id":id,"time":{"created":i},"text":"[redacted]"}),
                _ => json!({"type":"system","id":id,"time":{"created":i},"text":"[redacted]"}),
            };
        }
    }
    let mut result = json!({});
    result["info"] = s.info;
    result["messages"] = Value::Array(s.messages);
    data(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_util::temp::tempdir;

    fn fixture() -> Value {
        json!({
            "info":{
                "id":"ses_private","title":"private title","location":{"directory":"/private"},
                "projectID":"private","time":{"created":10,"updated":20},
                "model":{"providerID":"openai","id":"sample"},
                "tokens":{"input":7,"output":11,"reasoning":0,"cache":{"read":0,"write":0}},
                "cost":1.25,"permissions":[{"action":"*","resource":"*","effect":"allow"}]
            },
            "inbox":[{"type":"shell","command":"private command"}],
            "messages":[
                {"type":"user","id":"msg_private1","time":{"created":11},"text":"private prompt"},
                {"type":"assistant","id":"msg_private2","time":{"created":12,"completed":15},"agent":"build",
                "model":{"providerID":"openai","id":"sample"},"content":[{"type":"text","text":"private answer"}]},
                {"type":"shell","id":"running","status":"running"},
                {"type":"assistant","id":"partial","time":{"created":19}}
            ]
        })
    }

    #[test]
    fn import_restores_only_settled_history_in_destination() {
        let dir = tempdir().unwrap();
        let loc = json!({"directory":dir.path()});
        let session = decode(fixture(), loc.clone()).unwrap();
        assert_eq!(session.info["location"], loc);
        assert_eq!(session.info["tokens"]["input"], 7);
        assert_eq!(session.info["cost"], 1.25);
        assert!(session.info.get("permissions").is_none());
        assert!(session.inbox.is_empty());
        assert_eq!(session.messages.len(), 2);
        let plain = export(session, false).unwrap();
        assert_eq!(plain["data"]["messages"][1]["content"][0]["text"], "private answer");
        let restored = decode(plain["data"].clone(), loc).unwrap();
        let clean = export(restored, true).unwrap();
        assert!(!clean.to_string().contains("private"));
        #[cfg(feature = "wire-tests")]
        for transfer in [plain, clean] {
            serde_json::from_value::<opencode_api_types::SessionTransferData>(transfer["data"].clone()).unwrap();
        }
    }

    #[test]
    fn rejects_bad_ids_and_duplicate_messages() {
        let dir = tempdir().unwrap();
        let loc = json!({"directory":dir.path()});
        let mut body = fixture();
        body["info"]["id"] = json!("ses_../../outside");
        assert!(decode(body, loc.clone()).is_err());
        let mut body = fixture();
        body["messages"][1]["id"] = json!("msg_private1");
        assert!(decode(body, loc).is_err());
        assert!(decode(Value::Null, json!({"directory":dir.path()})).is_err());
    }
}
