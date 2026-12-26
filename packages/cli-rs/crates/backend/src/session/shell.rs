//! Foreground shell messages share IDs and lifecycle events with the TUI.
//! No terminal environment, shell command or output goes into model history.
use super::{App, Result, Value, id, json, now};

pub(crate) fn shell_event(app: &App, sid: &str, info: &Value, output: Option<Value>) -> Result<()> {
    let _lock = app.sessions.writer(sid)?;
    let mut s = app.sessions.read(sid)?;
    let event = id("evt");
    let time = now();
    let (name, payload) = match output {
        None => {
            if s.revert_index().is_some() {
                return Err("Redo or send a new message before starting a shell command.".into());
            }
            let mid = event.replacen("evt_", "msg_", 1);
            s.messages.push(json!({"type":"shell","id":mid,"time":{"created":time},
                "shellID":info["id"], "command":info["command"], "status":"running"}));
            s.info["time"]["busy"] = json!(time);
            ("shell.started", json!({"shell":info}))
        }
        Some(output) => {
            let msg = s
                .messages
                .iter_mut()
                .rev()
                .find(|m| m["type"] == "shell" && m["shellID"] == info["id"])
                .ok_or("This shell command is no longer in the session.")?;
            msg["time"]["completed"] = json!(time);
            msg["output"] = output.clone();
            msg["status"] = info["status"].clone();
            if !info["exit"].is_null() {
                msg["exit"] = info["exit"].clone();
            }
            s.info["time"]["idle"] = json!(time);
            ("shell.ended", json!({"shell":info,"output":output}))
        }
    };
    s.info["time"]["updated"] = json!(time);
    s.seq += 1;
    s.store(app)?;
    s.seq -= 1;
    s.emit_id(app, event, name, payload);
    Ok(())
}
