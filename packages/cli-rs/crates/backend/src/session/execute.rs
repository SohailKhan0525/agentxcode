use super::{App, CancellationToken, Permission, Result, Session, UNCLASSIFIED, Value, id, input, json, now};
use crate::inference::{self, Event, Usage};
use crate::providers::Endpoint;
use tokio::sync::mpsc;

#[path = "worker.rs"]
mod worker;

// One HTTP request emits one final meter reading. Tool rounds and
// independent workers each consume tokens and must be added separately.
impl Usage {
    fn add(&mut self, next: Self) {
        self.input = self.input.saturating_add(next.input);
        self.output = self.output.saturating_add(next.output);
        self.reasoning = self.reasoning.saturating_add(next.reasoning);
        self.cache_read = self.cache_read.saturating_add(next.cache_read);
        self.cache_write = self.cache_write.saturating_add(next.cache_write);
        self.total = self.total.saturating_add(next.total);
    }

    fn categories(self) -> Value {
        json!({"input":self.input,"output":self.output,"reasoning":self.reasoning,
           "cache":{"read":self.cache_read,"write":self.cache_write}})
    }

    fn unclassified(self) -> u64 {
        [self.input, self.output, self.reasoning, self.cache_read, self.cache_write]
            .into_iter()
            .fold(self.total, u64::saturating_sub)
    }

    fn record(self, info: &mut Value) {
        let old = &info["tokens"];
        let mut totals = self;
        totals.add(Self {
            input: old["input"].as_u64().unwrap_or_default(),
            output: old["output"].as_u64().unwrap_or_default(),
            reasoning: old["reasoning"].as_u64().unwrap_or_default(),
            cache_read: old["cache"]["read"].as_u64().unwrap_or_default(),
            cache_write: old["cache"]["write"].as_u64().unwrap_or_default(),
            total: 0,
        });
        info["tokens"] = totals.categories();
        let extra = self.unclassified();
        if extra != 0 {
            if !info["metadata"].is_object() {
                info["metadata"] = json!({});
            }
            let previous = info["metadata"][UNCLASSIFIED].as_u64().unwrap_or_default();
            info["metadata"][UNCLASSIFIED] = json!(previous.saturating_add(extra));
        }
    }
}

struct Output {
    mid: String,
    content: Vec<Value>,
    partial: Option<(&'static str, String)>,
    usage: Usage,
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
            Event::Usage(count) => self.usage.add(count),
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
    let mut output = Output { mid: mid.clone(), partial: None, content: vec![], usage: Usage::default() };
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
                    if !matches!(event,Event::AccessChanged|Event::Usage(_)) && time["firstToken"].is_null(){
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
    let usage = output.usage.categories();
    let extra = output.usage.unclassified();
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
    let mut step = json!({"assistantMessageID":mid,"tokens":usage,"cost":0});
    if extra != 0 {
        message["metadata"][UNCLASSIFIED] = json!(extra);
        step[UNCLASSIFIED] = json!(extra);
    }
    let result_data = if let Err(e) = result {
        let error = json!({"type":"GenerationError","message":e});
        idle["error"] = error.clone();
        message["error"] = error.clone();
        step["error"] = error.clone();
        s.emit(app, "step.failed", step);
        if outcome == "interrupted" { json!({"reason":"user"}) } else { json!({"error":error}) }
    } else {
        message["time"]["streamed"] = json!(end);
        message["finish"] = json!("stop");
        s.emit(app, "step.streamed", json!({"assistantMessageID":mid}));
        step["finish"] = json!("stop");
        step["rawFinish"] = json!("stop");
        s.emit(app, "step.ended", step);
        json!({})
    };
    s.messages.extend([message, idle]);
    s.info["time"]["updated"] = json!(end);
    s.info["time"]["idle"] = json!(end);
    s.info["outcome"] = json!(outcome);
    output.usage.record(&mut s.info);
    if extra != 0 {
        s.emit(app, "metadata.updated", json!({"metadata":s.info["metadata"]}));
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
    fn a_total_only_round_and_a_detailed_round_keep_their_separate_counts() {
        let mut usage = Usage { total: 17, ..Default::default() };
        usage.add(Usage { input: 11, output: 5, cache_read: 3, cache_write: 1, reasoning: 2, total: 22 });
        let mut info = json!({"metadata":{"label":"keep"}});
        usage.record(&mut info);
        assert_eq!(info["tokens"], json!({"input":11,"output":5,"reasoning":2,"cache":{"read":3,"write":1}}));
        assert_eq!(info["metadata"][UNCLASSIFIED], 17);
        usage.record(&mut info);
        assert_eq!(info["tokens"]["cache"]["read"], 6);
        assert_eq!(info["metadata"][UNCLASSIFIED], 34);
        assert_eq!(info["metadata"]["label"], "keep");
    }

    #[test]
    fn ordinal_counts_only_the_same_kind_of_fragment() {
        let mut output = Output { mid: "msg_test".into(), content: vec![], partial: None, usage: Usage::default() };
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
