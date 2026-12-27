use super::{App, CancellationToken, Permission, Result, Session, Value, id, input, json, now, tokens};
use crate::inference::{self, Event};
use crate::providers::Endpoint;
use tokio::sync::mpsc;

#[path = "worker.rs"]
mod worker;

struct Output {
    mid: String,
    content: Vec<Value>,
    partial: Option<(&'static str, String)>,
    input: u64,
    output: u64,
}
impl Output {
    // The client counts text and reasoning separately. Tool calls never consume ordinals.
    fn ordinal(&self, kind: &str) -> usize {
        self.content.iter().filter(|part| part["type"] == kind).count()
    }

    fn flush(&mut self, s: &mut Session, app: &App) {
        if let Some((kind, text)) = self.partial.take() {
            s.emit(
                app,
                &format!("{kind}.ended"),
                json!({"assistantMessageID":self.mid,"ordinal":self.ordinal(kind),"text":text}),
            );
            self.content.push(json!({"type":kind,"text":text}));
        }
    }
    fn delta(&mut self, s: &mut Session, app: &App, kind: &'static str, text: String) {
        if !matches!(&self.partial,Some((k,_)) if *k==kind) {
            self.flush(s, app);
            self.partial = Some((kind, String::new()));
            s.emit(
                app,
                &format!("{kind}.started"),
                json!({"assistantMessageID":self.mid,"ordinal":self.ordinal(kind)}),
            );
        }
        s.emit(
            app,
            &format!("{kind}.delta"),
            json!({"assistantMessageID":self.mid,"ordinal":self.ordinal(kind),"delta":text}),
        );
        self.partial.as_mut().unwrap().1.push_str(&text);
    }
    fn process(&mut self, s: &mut Session, app: &App, event: Event) {
        match event {
            Event::AccessChanged => app.changed("model.updated", &s.info["location"], json!({})),
            Event::Text(t) => self.delta(s, app, "text", t),
            Event::Reasoning(t) => self.delta(s, app, "reasoning", t),
            Event::Usage { input, output } => {
                self.input = self.input.saturating_add(input);
                self.output = self.output.saturating_add(output)
            }
            Event::ToolRequest { id: call, name, input, approval } => {
                self.flush(s, app);
                s.emit(app, "tool.input.started", json!({"assistantMessageID":self.mid,"id":call,"name":name}));
                s.emit(
                    app,
                    "tool.input.ended",
                    json!({"assistantMessageID":self.mid,"id":call,"text":input.to_string()}),
                );
                s.emit(
                    app,
                    "tool.called",
                    json!({"assistantMessageID":self.mid,"id":call,"input":input,"executed":false}),
                );
                let permission = id("per");
                let resource = input["command"]
                    .as_str()
                    .or_else(|| input["path"].as_str())
                    .or_else(|| input["pattern"].as_str())
                    .unwrap_or(".");
                let (action, metadata) = permission_details(&name, &input);
                let request = json!({"id":permission,"sessionID":s.sid(),"action":action,"resources":[resource],"save":[],
                    "source":{"type":"tool","messageID":self.mid,"id":call},"metadata":metadata,
                    "message":format!("Allow {name} in {}?\n{}",s.dir().display(),input)});
                app.sessions.approvals.lock().unwrap().insert(
                    permission,
                    Permission { location: s.info["location"].clone(), request: request.clone(), approve: approval },
                );
                app.changed("permission.asked", &s.info["location"], request);
                self.content.push(json!({"type":"tool","id":call,"name":name,"state":{"status":"running","input":input},"time":{"created":now()}}));
            }
            Event::ToolResult { id: call, output, error, change } => {
                if let Some(change) = change {
                    s.history.record(s.messages.len(), change);
                }
                let Some(part) = self.content.iter_mut().rev().find(|p| p["id"] == call) else { return };
                let content = json!([{"type":"text","text":output}]);
                part["time"]["completed"] = json!(now());
                part["state"]["content"] = content.clone();
                let mut data = json!({"assistantMessageID":self.mid,"id":call,"content":content,"executed":false});
                if error {
                    part["state"]["status"] = json!("error");
                    data["error"] = json!({"type":"ToolError","message":output});
                    part["state"]["error"] = data["error"].clone();
                    s.emit(app, "tool.failed", data);
                } else {
                    part["state"]["status"] = json!("completed");
                    s.emit(app, "tool.success", data);
                }
            }
        }
    }
}

pub(super) async fn run(
    app: &App,
    s: &mut Session,
    endpoint: Endpoint,
    stop: &CancellationToken,
    incoming: &mut mpsc::Receiver<super::Delivery>,
) -> Result<()> {
    let item = s.inbox.remove(0);
    if item["type"] == "compaction" {
        return super::compact::run(s, app, &item, "manual");
    }
    super::compact::automatic(s, app)?;
    let mut user = item["payload"].clone();
    user["type"] = json!("user");
    user["id"] = item["id"].clone();
    user["time"] = item["time"].clone();
    s.emit(app, "execution.started", json!({}));
    if s.info["title"].is_null() {
        let title = user["text"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or("Attachment")
            .chars()
            .take(72)
            .collect::<String>();
        s.info["title"] = json!(title);
        s.emit(app, "renamed", json!({"title":title}));
    }
    s.messages.push(user);
    s.info["time"]["busy"] = json!(now());
    s.store(app)?;
    s.emit(app, "inbox.delivered", json!({"inboxID":item["id"]}));
    let mid = id("msg");
    let worker = item["payload"]["metadata"]["worker"].as_str();
    let automated = item["payload"]["metadata"]["automation"] == true;
    let agent = if automated || worker.is_some() || item["payload"]["metadata"]["review"] == true {
        "plan"
    } else {
        s.info["agent"].as_str().unwrap_or("build")
    }
    .to_owned();
    let started = now();
    let model = s.info["model"].clone();
    s.emit(app, "step.started", json!({"assistantMessageID":mid,"agent":agent,"model":model,"started":started}));
    let (tx, mut rx) = mpsc::channel(16);
    let mut output = Output { mid: mid.clone(), partial: None, content: vec![], input: 0, output: 0 };
    let mut task = if automated {
        // Scheduled turns have no interactive user to authorize a tool.
        tokio::spawn(inference::run(endpoint, input::history(s), Default::default(), "worker".into(), tx))
    } else if let Some(command) = worker {
        let prompt = item["payload"]["text"].as_str().unwrap_or_default().to_owned();
        tokio::spawn(worker::run(endpoint, command.to_owned(), prompt, tx))
    } else {
        tokio::spawn(inference::run(endpoint, input::history(s), s.dir().to_path_buf(), agent.clone(), tx))
    };
    let mut time = json!({"created":started});
    let result = loop {
        tokio::select! {
            _=stop.cancelled()=>{task.abort();break Err("Interrupted".to_owned())}
            Some(entry)=incoming.recv()=>{
                let result=s.deliver(app,&entry.method,&entry.key,entry.body);
                let _=entry.reply.send(result);
            }
            msg=rx.recv()=>match msg{
                Some(event)=>{
                    if !matches!(event,Event::AccessChanged) && time["firstToken"].is_null(){
                        time["firstToken"]=json!(now());
                        s.emit(app,"step.first-token",json!({"assistantMessageID":mid}));
                    }
                    output.process(s,app,event)
                }
                None=>break (&mut task).await.unwrap_or_else(|_|Err("Model task exited unexpectedly".into())),
            }
        }
    };
    output.flush(s, app);
    let usage = tokens(output.input, output.output);
    let end = now();
    time["completed"] = json!(end);
    let outcome = if stop.is_cancelled() {
        "interrupted"
    } else if result.is_err() {
        "failed"
    } else {
        "succeeded"
    };
    let mut idle = json!({"type":"idle","outcome":outcome,"id":id("msg"),"time":{"created":end}});
    let mut message = json!({"id":mid,"type":"assistant","agent":agent,"model":model,"content":output.content,"tokens":usage,"cost":0,"time":time});
    let result_data = if let Err(e) = result {
        let error = json!({"type":"GenerationError","message":e});
        idle["error"] = error.clone();
        message["error"] = error.clone();
        s.emit(app, "step.failed", json!({"assistantMessageID":mid,"error":error}));
        if outcome == "interrupted" { json!({"reason":"user"}) } else { json!({"error":error}) }
    } else {
        message["time"]["streamed"] = json!(end);
        message["finish"] = json!("stop");
        s.emit(app, "step.streamed", json!({"assistantMessageID":mid}));
        s.emit(
            app,
            "step.ended",
            json!({"assistantMessageID":mid,"finish":"stop","rawFinish":"stop","tokens":usage,"cost":0}),
        );
        json!({})
    };
    s.messages.extend([message, idle]);
    s.info["time"]["updated"] = json!(end);
    s.info["time"]["idle"] = json!(end);
    s.info["outcome"] = json!(outcome);
    for k in ["input", "output"] {
        s.info["tokens"][k] =
            json!(s.info["tokens"][k].as_u64().unwrap_or(0).saturating_add(usage[k].as_u64().unwrap_or(0)))
    }
    s.emit(app, "usage.updated", json!({"tokens":s.info["tokens"],"cost":0}));
    s.store(app)?;
    s.emit(app, &format!("execution.{outcome}"), result_data);
    Ok(())
}

/// The TUI uses a single edit permission for write and edit. Build a preview
/// from the proposed operation, without reading any file before approval.
fn permission_details<'a>(name: &'a str, input: &Value) -> (&'a str, Value) {
    let mut metadata = json!({"required":true});
    if !matches!(name, "write" | "edit") {
        return (name, metadata);
    }
    let path = input["path"].as_str().unwrap_or_default();
    let (operation, before, after) = if name == "write" {
        ("Create or overwrite the entire file", "", input["content"].as_str().unwrap_or_default())
    } else {
        let op = if input["replaceAll"] == true { "Replace all matches" } else { "Replace one exact match" };
        (op, input["oldString"].as_str().unwrap_or_default(), input["newString"].as_str().unwrap_or_default())
    };
    let mut preview = format!(
        "--- a/{path}\n+++ b/{path}\n@@ -1,{} +1,{} @@ {operation}\n",
        before.lines().count(),
        after.lines().count()
    );
    for (prefix, text) in [('-', before), ('+', after)] {
        for line in text.lines() {
            preview.push(prefix);
            preview.push_str(line);
            preview.push('\n');
        }
    }
    metadata["diff"] = Value::String(preview);
    ("edit", metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinal_counts_only_the_same_kind_of_fragment() {
        let mut output = Output { mid: "msg_test".into(), content: vec![], partial: None, input: 0, output: 0 };
        output.content =
            vec![json!({"type":"reasoning"}), json!({"type":"text"}), json!({"type":"tool"}), json!({"type":"text"})];
        assert_eq!(output.ordinal("text"), 2);
        assert_eq!(output.ordinal("reasoning"), 1);
    }

    #[test]
    fn permissions_use_explicit_prompts_and_explain_mutations() {
        let (action, meta) = permission_details("write", &json!({"path":"sample","content":"one\ntwo"}));
        assert_eq!(action, "edit");
        assert_eq!(meta["required"], true);
        let diff = meta["diff"].as_str().unwrap();
        assert!(diff.contains("overwrite") && diff.contains("+one\n+two"));
        let (_, meta) =
            permission_details("edit", &json!({"path":"sample","oldString":"one","newString":"two","replaceAll":true}));
        let diff = meta["diff"].as_str().unwrap();
        assert!(diff.contains("all matches") && diff.contains("-one\n+two"));
        let (action, meta) = permission_details("shell", &json!({"command":"pwd"}));
        assert_eq!(action, "shell");
        assert_eq!(meta["required"], true);
    }
}
