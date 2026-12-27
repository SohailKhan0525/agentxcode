//! Sessions live in separate private files. A writer owns a session until its
//! generation completes, but other clients can read its last committed state.
use crate::{
    providers::Providers,
    routes::project,
    service::{App, Query, Result, VERSION, id, now, write_private},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

mod changes;
mod compact;
mod execute;
pub(crate) use changes::Change;
mod input;
pub(crate) fn contains_secret(text: &str) -> bool {
    input::CREDENTIAL.is_match(text)
}
mod legacy;
mod shell;
mod stats;
pub(crate) use shell::shell_event;

#[derive(Default, Serialize, Deserialize)]
struct Session {
    info: Value,
    messages: Vec<Value>,
    seq: u64,
    #[serde(default)]
    inbox: Vec<Value>,
    #[serde(default, skip_serializing_if = "changes::History::empty")]
    history: changes::History,
    // Shared only by the running generation and its queue, never the session file.
    #[serde(skip)]
    guard: crate::inference::Guard,
}

struct Permission {
    location: Value,
    request: Value,
    approve: oneshot::Sender<bool>,
}
struct Delivery {
    method: String,
    key: String,
    body: Value,
    reply: oneshot::Sender<Result<Value>>,
}
#[derive(Clone)]
struct Running {
    queue: mpsc::Sender<Delivery>,
    stop: CancellationToken,
    done: CancellationToken,
}
pub struct Sessions {
    dir: PathBuf,
    admission: tokio::sync::Mutex<()>,
    active: Mutex<HashMap<String, Running>>,
    approvals: Mutex<HashMap<String, Permission>>,
}
fn valid(s: &str) -> bool {
    s.starts_with("ses_") && s.len() <= 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn data(v: Value) -> Result<Value> {
    Ok(json!({"data":v}))
}
const UNCLASSIFIED: &str = "agentxcodeUnclassifiedTokens";

fn tokens(input: u64, output: u64) -> Value {
    json!({"input":input,"output":output,"reasoning":0,"cache":{"read":0,"write":0}})
}

impl Sessions {
    pub(crate) fn active_count(&self) -> usize {
        self.active.lock().unwrap().len()
    }

    pub fn new(dir: PathBuf) -> Self {
        Self { dir, admission: Default::default(), active: Mutex::default(), approvals: Mutex::default() }
    }
    fn open(&self, sid: &str) -> Result<std::io::BufReader<fs::File>> {
        if !valid(sid) || self.dir.is_symlink() {
            return Err("Unknown session".into());
        }
        let file = self.dir.join(format!("{sid}.json"));
        if !file.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
            return Err("Unknown Rust session".into());
        }
        let f = fs::File::open(file).map_err(|_| "Unknown Rust session")?;
        Ok(std::io::BufReader::new(f))
    }
    fn read(&self, sid: &str) -> Result<Session> {
        let s: Session = serde_json::from_reader(self.open(sid)?).map_err(|_| "Unable to read session")?;
        if s.info["id"] != sid || !s.info["location"]["directory"].is_string() {
            return Err("Invalid session file".into());
        }
        Ok(s)
    }
    pub fn directory(&self, sid: &str) -> Result<PathBuf> {
        Ok(self.read(sid)?.dir().to_owned())
    }
    fn writer(&self, sid: &str) -> Result<fs::File> {
        if !valid(sid) {
            return Err("Invalid session ID".into());
        }
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(format!("{sid}.lock")))
            .map_err(|e| e.to_string())?;
        file.try_lock().map_err(|_| "Session busy. Wait for completion or interrupt it first.")?;
        Ok(file)
    }
    pub fn pending(&self, sid: Option<&str>, location: Option<&Value>) -> Value {
        self.approvals
            .lock()
            .unwrap()
            .values()
            .filter(|p| sid.is_none_or(|s| s == p.request["sessionID"]) && location.is_none_or(|l| l == &p.location))
            .map(|p| p.request.clone())
            .collect()
    }
    fn list(&self, q: &Query) -> Result<Value> {
        let mut rows = vec![];
        let needle = q.get("search").map(|s| s.to_lowercase()).unwrap_or_default();
        for entry in fs::read_dir(&self.dir).map_err(|e| e.to_string())?.flatten() {
            let name = entry.file_name();
            let Some(sid) = name.to_str().and_then(|s| s.strip_suffix(".json")) else { continue };
            // The session picker only needs metadata. Serde skips the body
            // directly from the reader, without allocating messages or attachments.
            #[derive(Deserialize)]
            struct Summary {
                info: Value,
                #[serde(rename = "messages")]
                _messages: serde::de::IgnoredAny,
                #[serde(rename = "seq")]
                _seq: u64,
            }
            let Ok(reader) = self.open(sid) else { continue };
            let Ok(Summary { info: item, .. }) = serde_json::from_reader(reader) else { continue };
            if item["id"] != sid || !item["location"]["directory"].is_string() {
                continue;
            }
            if q.get("project").or_else(|| q.get("projectID")).is_some_and(|id| item["projectID"] != id.as_str())
                || q.get("parentID").is_some_and(|id| {
                    if id == "null" || id.is_empty() {
                        !item["parentID"].is_null()
                    } else {
                        item["parentID"] != id.as_str()
                    }
                })
                || q.get("directory")
                    .or_else(|| q.get("location[directory]"))
                    .is_some_and(|dir| item["location"]["directory"] != dir.as_str())
                || (item["time"]["archived"].is_number()
                    && !matches!(q.get("archived").map(String::as_str), Some("true" | "include" | "only")))
                || !item["title"].as_str().unwrap_or_default().to_lowercase().contains(&needle)
            {
                continue;
            }
            rows.push(item);
        }
        rows.sort_by_key(|i| std::cmp::Reverse(i["time"]["updated"].as_u64().unwrap_or_default()));
        if q.get("order").is_some_and(|s| s == "asc") {
            rows.reverse()
        }
        page(rows, q)
    }
}
fn page(rows: Vec<Value>, q: &Query) -> Result<Value> {
    let start = q.get("cursor").and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
    let limit = q.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(200).clamp(1, 2000);
    let mut cursor = json!({});
    if start.saturating_add(limit) < rows.len() {
        cursor["next"] = json!((start + limit).to_string())
    }
    if start > 0 {
        cursor["previous"] = json!(start.saturating_sub(limit).to_string())
    }
    Ok(json!({"data":rows.into_iter().skip(start).take(limit).collect::<Vec<_>>(),"cursor":cursor}))
}
impl Session {
    fn enqueue(&mut self, app: &App, item: Value) -> Result<()> {
        if self.inbox.len() >= 8 {
            return Err("The session queue is full".into());
        }
        let at = if item["delivery"] == "steer" {
            self.inbox.iter().position(|v| v["delivery"] == "queue").unwrap_or(self.inbox.len())
        } else {
            self.inbox.len()
        };
        self.inbox.insert(at, item);
        if let Err(e) = self.store(app) {
            self.inbox.remove(at);
            return Err(e);
        }
        self.emit(app, "inbox.enqueued", json!({"inboxID":self.inbox[at]["id"],"item":self.inbox[at]}));
        Ok(())
    }
    fn deliver(&mut self, app: &App, method: &str, key: &str, body: Value) -> Result<Value> {
        if method == "POST" && key == "compact" {
            return compact::request(self, app, &body, true);
        }
        if method == "POST" {
            let item = input::admit(self, body, key == "command")?;
            self.guard.check(&item)?;
            if !self.messages.iter().chain(&self.inbox).any(|v| v["id"] == item["id"]) {
                self.enqueue(app, item.clone())?;
            }
            return if key == "command" { Ok(Value::Null) } else { data(item) };
        }
        let index = self.inbox.iter().position(|v| v["id"] == key).ok_or("Unknown inbox item")?;
        match method {
            "DELETE" => {
                self.inbox.remove(index);
                self.emit(app, "inbox.cancelled", json!({"inboxID":key}));
            }
            "PATCH" if matches!(body["delivery"].as_str(), Some("queue" | "steer")) => {
                self.inbox[index]["delivery"] = body["delivery"].clone();
                self.inbox.sort_by_key(|v| v["delivery"] == "queue");
                self.emit(app, "inbox.delivery.changed", json!({"inboxID":key,"delivery":body["delivery"]}));
            }
            _ => return Err("Invalid inbox change".into()),
        }
        self.store(app)?;
        Ok(Value::Null)
    }
    fn sid(&self) -> &str {
        self.info["id"].as_str().unwrap()
    }
    fn dir(&self) -> &Path {
        Path::new(self.info["location"]["directory"].as_str().unwrap())
    }
    fn store(&self, app: &App) -> Result<()> {
        let path = app.sessions.dir.join(format!("{}.json", self.sid()));
        write_private(&path, self).map_err(|e| e.to_string())
    }
    fn emit(&mut self, app: &App, name: &str, payload: Value) {
        self.emit_id(app, id("evt"), name, payload);
    }
    fn emit_id(&mut self, app: &App, event_id: String, name: &str, mut payload: Value) {
        payload["sessionID"] = self.info["id"].clone();
        let mut event = json!({"id":event_id,"type":format!("session.{name}"),"location":self.info["location"],"created":now(),"data":payload});
        if matches!(name, "step.ended" | "step.failed")
            && let Some(extra) = event["data"].as_object_mut().unwrap().remove(UNCLASSIFIED)
        {
            event["metadata"][UNCLASSIFIED] = extra;
        }
        if !name.ends_with(".delta") && name != "usage.updated" {
            self.seq += 1;
            event["durable"] = json!({"aggregateID":self.sid(),"seq":self.seq,"version":1});
        }
        app.emit(event);
    }
    fn revert_index(&self) -> Option<usize> {
        let id = self.info["revert"]["messageID"].as_str()?;
        self.messages.iter().position(|v| v["id"] == id)
    }
    fn commit_revert(&mut self, app: &App) {
        if let Some(index) = self.revert_index() {
            let boundary = self.messages[index]["id"].clone();
            self.messages.truncate(index);
            self.history.truncate(index);
            self.info.as_object_mut().unwrap().remove("revert");
            self.emit(app, "revert.committed", json!({"to":boundary}));
        }
    }
}

fn create(app: &App, body: &Value, location: Value, mut messages: Vec<Value>) -> Result<Value> {
    let sid = body["id"].as_str().map(str::to_owned).unwrap_or_else(|| id("ses"));
    let _lock = app.sessions.writer(&sid)?;
    if app.sessions.dir.join(format!("{sid}.json")).exists() {
        return data(app.sessions.read(&sid)?.info);
    }
    let dir = Path::new(location["directory"].as_str().ok_or("Missing directory")?);
    let mut info = json!({"id":sid,"projectID":project(dir)["id"],"location":location,"agent":"build","cost":0,"tokens":tokens(0,0),"time":{"created":now(),"updated":now()}});
    for key in ["model", "title", "agent", "parentID", "metadata", "permissions"] {
        if !body[key].is_null() {
            info[key] = body[key].clone()
        }
    }
    // Metering belongs to the service. New sessions (including forks) start at zero.
    if let Some(fields) = info["metadata"].as_object_mut() {
        fields.remove(UNCLASSIFIED);
    }
    // Resolve an unspecified model only after verifying the current account at dispatch.
    if let Some(before) = body["before"].as_str() {
        let index = messages.iter().position(|m| m["id"] == before).ok_or("Unknown message")?;
        messages.truncate(index);
    }
    if let Some(source) = body["fork"]["sessionID"].as_str().filter(|s| valid(s))
        && let Some(last) = messages.last()
    {
        info["fork"] = json!({"sessionID":source,"boundary":{"type":"through","messageID":last["id"]}});
    }
    let mut s = Session { info, messages, ..Default::default() };
    let mut created = s.info.clone();
    created["version"] = json!(VERSION);
    created["slug"] = json!(sid);
    s.emit(app, "created", created);
    s.store(app)?;
    data(s.info)
}

pub async fn route(
    app: &Arc<App>,
    method: &str,
    parts: &[&str],
    q: &Query,
    body: Value,
    location: Value,
) -> Result<Value> {
    let sessions = &app.sessions;
    let (sid, rest) = match (method, parts) {
        ("POST", ["import"]) => return legacy::import(app, body, location),
        ("GET", ["stats"]) => return stats::stats(sessions, q),
        ("GET", []) => return sessions.list(q),
        ("POST", []) => return create(app, &body, location, vec![]),
        ("GET", ["active"]) => {
            let mut state = json!({});
            for key in sessions.active.lock().unwrap().keys() {
                state[key] = json!({"type":"busy"})
            }
            return data(state);
        }
        (_, [sid, rest @ ..]) if valid(sid) => (*sid, rest),
        _ => return Err("Unknown session route".into()),
    };
    // The TUI sets the model, environment and viewed time concurrently.
    // Protect only these short updates. A wait or interrupt must always be able to reach the running task.
    let _admission = if method != "GET" && !matches!(rest, ["wait" | "interrupt"] | ["permission", ..]) {
        Some(sessions.admission.lock().await)
    } else {
        None
    };
    let running = sessions.active.lock().unwrap().get(sid).cloned();
    if body.get("_automation").is_some() && running.is_some() {
        return Err("Session busy. Wait for completion before running the automation.".into());
    }
    match (method, rest) {
        // Accept the client environment update, but never persist a terminal environment
        // or forward inherited credentials into untrusted model-requested subprocesses.
        ("PUT", ["environment"]) => return Ok(Value::Null),
        ("POST", ["view"]) if running.is_some() => return Ok(Value::Null),
        ("POST", ["model"]) if running.is_some() && sessions.read(sid)?.info["model"] == body["model"] => {
            return Ok(Value::Null);
        }
        ("POST", ["wait"]) => {
            if let Some(r) = running {
                r.done.cancelled().await
            }
            return Ok(Value::Null);
        }
        ("POST", ["interrupt"]) => {
            if let Some(r) = &running {
                r.stop.cancel()
            }
            let stopped = crate::jobs::interrupt(sid);
            return Ok(json!({"interrupted":running.is_some() || stopped}));
        }
        ("GET", ["permission"]) => return data(sessions.pending(Some(sid), None)),
        ("GET", ["permission", pid]) => {
            let approvals = sessions.approvals.lock().unwrap();
            let permission =
                approvals.get(*pid).filter(|p| p.request["sessionID"] == sid).ok_or("Unknown permission")?;
            return data(permission.request.clone());
        }
        ("POST", ["permission", pid, "reply"]) => {
            let mut approvals = sessions.approvals.lock().unwrap();
            if !approvals.get(*pid).is_some_and(|p| p.request["sessionID"] == sid) {
                return Err("Unknown permission".into());
            }
            let p = approvals.remove(*pid).unwrap();
            let accept = matches!(body["decision"].as_str(), Some("once" | "always"));
            app.changed(
                "permission.replied",
                &p.location,
                json!({"sessionID":sid,"requestID":pid,"reply":if accept{"once"}else{"reject"}}),
            );
            let _ = p.approve.send(accept);
            return Ok(Value::Null);
        }
        _ => {}
    }
    let key = match (method, rest) {
        ("POST", [k @ ("prompt" | "command" | "compact")]) => Some(*k),
        ("DELETE" | "PATCH", ["inbox", k]) => Some(*k),
        _ => None,
    };
    if let (Some(r), Some(key)) = (&running, key) {
        let (tx, rx) = oneshot::channel();
        let delivery = Delivery { method: method.into(), key: key.into(), body, reply: tx };
        r.queue.send(delivery).await.map_err(|_| "Session is ending. Retry your message.")?;
        return rx.await.map_err(|_| "Session is ending. Retry your message.")?;
    }
    if method != "GET" && crate::jobs::busy(sid) {
        match (method, rest) {
            ("POST", ["view"]) => return Ok(Value::Null),
            ("DELETE", []) => {}
            _ => return Err("A shell command is running. Wait for it or interrupt it first.".into()),
        }
    }
    let writer = if method == "GET" || rest == ["fork"] { None } else { Some(sessions.writer(sid)?) };
    let mut s = sessions.read(sid)?;
    match (method, rest) {
        ("GET", ["export"]) => return legacy::export(s, q.get("sanitize").is_some_and(|v| v == "true" || v == "1")),
        ("GET", []) => return data(s.info),
        ("GET", ["message"]) => {
            if q.get("order").is_some_and(|v| v == "desc") {
                s.messages.reverse()
            }
            return page(s.messages, q);
        }
        ("GET", ["message", mid]) => {
            return data(s.messages.into_iter().find(|m| m["id"] == *mid).ok_or("Unknown message")?);
        }
        ("GET", ["context"]) => return data(json!(compact::context(&s))),
        ("POST", ["compact"]) => return compact::request(&mut s, app, &body, false),
        ("GET", ["inbox"]) => return data(json!(s.inbox)),
        ("PATCH" | "DELETE", ["inbox", key]) => return s.deliver(app, method, key, body),
        ("GET", ["form"]) => return data(json!([])),
        ("GET", ["diff"]) => return s.diff(q),
        ("POST", ["fork"]) => {
            let mut copy = s.info;
            copy.as_object_mut().unwrap().remove("id");
            copy["title"] = json!(format!("{} (fork)", copy["title"].as_str().unwrap_or("Session")));
            copy["before"] = body["before"].clone();
            copy["fork"] = json!({"sessionID":sid});
            return create(app, &copy, copy["location"].clone(), s.messages);
        }
        ("DELETE", []) => {
            fs::remove_file(sessions.dir.join(format!("{sid}.json"))).map_err(|e| e.to_string())?;
            crate::terminal::end_session(sid);
            crate::jobs::end_session(sid);
            s.emit(app, "deleted", json!({"projectID":s.info["projectID"]}));
            return Ok(Value::Null);
        }
        ("PATCH", []) => {
            if let Some(title) = body["title"].as_str() {
                s.info["title"] = json!(title);
                s.emit(app, "renamed", json!({"title":title}))
            }
            if let Some(archive) = body["archived"].as_bool() {
                if archive {
                    s.info["time"]["archived"] = json!(now());
                    s.emit(app, "archived", json!({}))
                } else {
                    s.info["time"].as_object_mut().unwrap().remove("archived");
                    s.emit(app, "unarchived", json!({}))
                }
            }
            if body["metadata"].is_object() {
                let mut metadata = body["metadata"].clone();
                metadata.as_object_mut().unwrap().remove(UNCLASSIFIED);
                if let Some(amount) = s.info["metadata"][UNCLASSIFIED].as_u64() {
                    metadata[UNCLASSIFIED] = json!(amount);
                }
                s.info["metadata"] = metadata;
            }
        }
        ("POST", ["move"]) => {
            if running.is_some() || !s.inbox.is_empty() || !s.info["revert"].is_null() || !s.history.empty() {
                return Err("Finish pending work first. Fork a session with edit history before moving it.".into());
            }
            let target = crate::worktree::move_session(s.dir(), &s.info["projectID"], &body).await?;
            let project = project(&target);
            let location = json!({"directory":target});
            s.info["location"] = location.clone();
            s.info["projectID"] = project["id"].clone();
            let mut payload = json!({"location":location,"projectID":project["id"]});
            s.info.as_object_mut().unwrap().remove("subpath");
            if let Some(base) = project["directory"].as_str()
                && let Ok(sub) = target.strip_prefix(base)
                && !sub.as_os_str().is_empty()
            {
                let relative = json!(sub.to_string_lossy().replace('\\', "/"));
                s.info["subpath"] = relative.clone();
                payload["subpath"] = relative;
            }
            s.emit(app, "moved", payload);
        }
        ("POST", ["agent"]) => {
            if !matches!(body["agent"].as_str(), Some("plan" | "build")) {
                return Err("Unknown agent".into());
            }
            s.info["agent"] = body["agent"].clone();
            s.emit(app, "agent.selected", body)
        }
        ("POST", ["model"]) => {
            Providers::verified(s.dir(), &app.paths.data).await?.resolve(&body["model"])?;
            if s.info["model"] == body["model"] {
                return Ok(Value::Null);
            }
            s.info["model"] = body["model"].clone();
            s.emit(app, "model.selected", body)
        }
        ("POST", ["view"]) => {
            s.info["time"]["viewed"] = json!(now());
            s.emit(app, "viewed", body);
            return s.store(app).map(|_| Value::Null);
        }
        ("POST", ["revert", "stage"]) => return s.revert(app, Some(&body)),
        ("DELETE", ["revert"]) => return s.revert(app, None),
        ("POST", ["revert", "commit"]) => s.commit_revert(app),
        ("POST", ["prompt" | "command"]) => {
            if !s.inbox.is_empty() {
                return Err("Review and remove orphaned queued messages before submitting new work.".into());
            }
            let command = rest == ["command"];
            let automation = body.get("_automation").cloned();
            let mut input = input::admit(&s, body, command)?;
            let mid = input["id"].as_str().unwrap();
            if s.messages.iter().any(|m| m["id"] == mid) || s.inbox.iter().any(|m| m["id"] == mid) {
                return if command { Ok(Value::Null) } else { data(input) };
            }
            let providers = Providers::verified(s.dir(), &app.paths.data).await?;
            if s.info["model"].is_null() {
                s.info["model"] = providers
                    .default_model()
                    .ok_or("Connect a provider with /connect and choose a model with /models.")?
            }
            let mut endpoint = providers.resolve(&s.info["model"])?;
            if let Some(pin) = automation {
                crate::automation::validate(&pin, &s.info, &endpoint)?;
                input["payload"]["metadata"]["automation"] = json!(true);
            }
            // Avoid creating a user turn for a request known to be cooling down.
            crate::inference::limits::Scope::inference(&endpoint)?.check()?;
            endpoint.guard.check(&input)?;
            s.guard = endpoint.guard.clone();
            s.commit_revert(app);
            s.enqueue(app, input.clone())?;
            let (queue, mut incoming) = mpsc::channel::<Delivery>(8);
            let task = Running { queue, stop: CancellationToken::new(), done: CancellationToken::new() };
            sessions.active.lock().unwrap().insert(sid.to_string(), task.clone());
            let ctx = app.clone();
            tokio::spawn(async move {
                let owner = s.sid().to_string();
                let registration = endpoint.plan_data.as_deref().and_then(crate::chatgpt::registration);
                let mut first = true;
                while !s.inbox.is_empty() && !task.stop.is_cancelled() {
                    // A connection may have changed while another request was running.
                    // Never silently send queued work on another key or subscription.
                    if !first && s.inbox[0]["type"] != "compaction" {
                        let next = tokio::select! {
                            _ = task.stop.cancelled() => break,
                            next = Providers::verified(s.dir(), &ctx.paths.data) => next,
                        };
                        let Some(next) = next.and_then(|p| p.resolve(&s.info["model"])).ok().filter(|next| {
                            next.base_url == endpoint.base_url
                                && next.protocol == endpoint.protocol
                                && next.model == endpoint.model
                                && next.variant == endpoint.variant
                                && next.thinking_budget == endpoint.thinking_budget
                                && next.api_key == endpoint.api_key
                                && next.headers == endpoint.headers
                                && next.plan_data == endpoint.plan_data
                                && next.plan_data.as_deref().and_then(crate::chatgpt::registration) == registration
                        }) else {
                            let error = json!({"type":"GenerationError","message":"Connection changed or no longer available. Review queued messages and choose a model with /models."});
                            s.emit(&ctx, "execution.failed", json!({"error":error}));
                            break;
                        };
                        // Other connections and account tokens can rotate between prompts.
                        s.guard = next.guard.clone();
                        endpoint = next;
                        if let Err(message) = s.guard.check(&s.inbox[0]) {
                            s.emit(
                                &ctx,
                                "execution.failed",
                                json!({"error":{"type":"GenerationError","message":message}}),
                            );
                            break;
                        }
                    }
                    first = false;
                    if let Err(message) = execute::run(&ctx, &mut s, endpoint.clone(), &task.stop, &mut incoming).await
                    {
                        s.emit(&ctx, "execution.failed", json!({"error":{"type":"StorageError","message":message}}));
                        break;
                    }
                    if s.info["outcome"] != "succeeded" {
                        break;
                    }
                }
                incoming.close();
                ctx.sessions.approvals.lock().unwrap().retain(|_, p| p.request["sessionID"] != owner);
                ctx.sessions.active.lock().unwrap().remove(&owner);
                drop(writer);
                task.done.cancel();
            });
            return if command { Ok(Value::Null) } else { data(input) };
        }
        _ => return Err(format!("Unknown session route {method} {}", rest.join("/"))),
    }
    s.info["time"]["updated"] = json!(now());
    s.store(app)?;
    Ok(Value::Null)
}

#[cfg(test)]
mod storage_tests {
    use super::*;
    #[test]
    fn saved_credentials_guard_queued_work_without_entering_session_storage() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let dir = opencode_util::temp::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join(".git")).unwrap();
        let config = json!({"enabled_providers":["localdemo"],"providers":{"localdemo":{
            "settings":{"baseURL":"http://127.0.0.1:4321/v1"},"models":{"sample":{}}
        }}});
        fs::write(root.join("agentxcode.json"), config.to_string()).unwrap();
        let account = json!([{"id":"test","integrationID":"another","label":"test","active":true,
            "value":{"type":"key","key":"opaque-credential"}},
            {"id":"old","integrationID":"another","label":"old","active":false,
            "value":{"type":"key","key":"opaque-previous"}}]);
        write_private(&root.join("native-credentials.json"), &account).unwrap();
        let plan = root.join("chatgpt");
        fs::create_dir(&plan).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&plan, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let profile = json!({"revision":"r","ext_agent_host_id":"host","account":{
            "client_id":"c","subject":"s","session":{"id_token":"opaque-identity",
            "access_token":"opaque-access","refresh_token":"opaque-refresh",
            "expires_at":1,"refresh_after":1,"scopes":[]}
        }});
        write_private(&plan.join("account.json"), &profile).unwrap();
        let ep =
            Providers::load(root, root).unwrap().resolve(&json!({"providerID":"localdemo","id":"sample"})).unwrap();
        let session = Session {
            info: json!({"id":"ses_test","location":{"directory":root}}),
            guard: ep.guard,
            ..Default::default()
        };
        for key in ["opaque-credential", "opaque-previous", "opaque-identity", "opaque-access", "opaque-refresh"] {
            let uri = format!("data:text/plain;base64,{}", STANDARD.encode(key));
            for body in [json!({"text":key}), json!({"files":[{"uri":uri}],"delivery":"queue"})] {
                let item = input::admit(&session, body, false).unwrap();
                assert!(!session.guard.check(&item).unwrap_err().contains(key));
            }
        }
        let text = serde_json::to_string(&session).unwrap();
        assert!(!text.contains("opaque-") && !text.contains("guard"));
    }

    #[test]
    fn metadata_scan_skips_links_and_invalid_files() {
        let dir = opencode_util::temp::tempdir().unwrap();
        let files = Sessions::new(dir.path().to_owned());
        let mut session = Session {
            info: json!({"id":"ses_test","location":{"directory":"/example"},"title":"Example"}),
            messages: vec![json!({"text":"x".repeat(200_000)})],
            ..Session::default()
        };
        let path = dir.path().join("ses_test.json");
        write_private(&path, &session).unwrap();
        fs::write(dir.path().join("ses_incomplete.json"), b"{").unwrap();
        let listing = files.list(&Query::new()).unwrap();
        assert_eq!(listing["data"], json!([session.info]));
        assert_eq!(files.read("ses_test").unwrap().messages, session.messages);
        session.info["title"] = json!("Updated");
        write_private(&path, &session).unwrap();
        assert_eq!(files.list(&Query::new()).unwrap()["data"][0]["title"], "Updated");
        #[cfg(unix)]
        {
            let target = dir.path().join("original.json");
            fs::rename(&path, &target).unwrap();
            std::os::unix::fs::symlink(target, &path).unwrap();
            assert!(files.read("ses_test").is_err());
            assert_eq!(files.list(&Query::new()).unwrap()["data"], json!([]));
        }
    }
}
