//! Local prompt timers. Only a user or authenticated client can create one.
//! Claim a due slot on disk before dispatch so two servers cannot both send it.
//! The destination session still enforces credential, variant and cooldown checks.
mod timer;

use crate::providers::{Endpoint, Providers};
use crate::service::{App, Query, Result, id, now, write_private};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, io::Read, path::Path, sync::Arc, time::Duration};

const FILE: &str = "rust-automations.json";
const MAX_FILE: u64 = 2 * 1024 * 1024;
const LIMIT: usize = 64;
const CHANGED: &str = "Session, model or connection changed. Review the session and recreate this automation.";
const MISSING: &str = "Unknown automation";
const USAGE: &str = "Use /automation in 30m | prompt, /automation every 1h | prompt, or /automation cron 0 9 * * 1-5 | prompt. Enable the draft in /automations. Each run can incur model costs.";

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    info: Value,
    // Never return account identifiers, credential fingerprints or headers in public responses.
    binding: String,
    #[serde(default)]
    claim: Option<u64>,
}

fn load(dir: &Path) -> Result<Vec<Entry>> {
    let path = dir.join(FILE);
    let private = "Automations require a private, regular storage file.";
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(private.into()),
    };
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(private.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
            return Err(private.into());
        }
    }
    let file = fs::File::open(&path).map_err(|_| private)?;
    let reader = std::io::BufReader::new(file.take(MAX_FILE + 1));
    let rows: Vec<Entry> = serde_json::from_reader(reader).map_err(|_| "Cannot read the local automations file.")?;
    if rows.len() > LIMIT || rows.iter().any(|row| !row.info["id"].is_string() || !row.info["time"].is_object()) {
        return Err("Invalid local automations file.".into());
    }
    Ok(rows)
}

// All writes are short, with no provider or session calls under this lock.
fn change<T>(dir: &Path, edit: impl FnOnce(&mut Vec<Entry>) -> Result<T>) -> Result<T> {
    let path = dir.join("rust-automations.lock");
    let busy = "Automations are busy. Try again.";
    if path.is_symlink() {
        return Err(busy.into());
    }
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).map_err(|_| busy)?;
    lock.try_lock().map_err(|_| busy)?;
    let mut rows = load(dir)?;
    let reply = edit(&mut rows)?;
    if rows.len() > LIMIT || serde_json::to_vec(&rows).map_err(|_| "Invalid automation")?.len() as u64 > MAX_FILE {
        return Err("Local automation storage is full. Delete an unused automation.".into());
    }
    write_private(&dir.join(FILE), &rows).map_err(|_| "Cannot save automations.")?;
    Ok(reply)
}

fn binding(info: &Value, target: &Endpoint) -> Result<String> {
    let plan = match &target.plan_data {
        Some(data) => Some(crate::plan::identity(data).ok_or(CHANGED)?),
        None => None,
    };
    let key = serde_json::to_vec(&(
        &info["projectID"],
        &info["location"]["directory"],
        &info["model"],
        &target.base_url,
        &target.protocol,
        &target.model,
        &target.variant,
        target.thinking_budget,
        &target.api_key,
        &target.headers,
        plan,
    ))
    .map_err(|_| CHANGED)?;
    Ok(URL_SAFE_NO_PAD.encode(ring::digest::digest(&ring::digest::SHA256, &key).as_ref()))
}

pub(crate) fn validate(pin: &Value, info: &Value, target: &Endpoint) -> Result<()> {
    if !info["time"]["archived"].is_null() || !info["revert"].is_null() || pin != &binding(info, target)? {
        return Err(CHANGED.into());
    }
    Ok(())
}

async fn session(app: &Arc<App>, sid: &str) -> Result<Value> {
    if !sid.starts_with("ses_") {
        return Err("Invalid automation session ID.".into());
    }
    let mut response = crate::session::route(app, "GET", &[sid], &Query::new(), Value::Null, Value::Null).await?;
    let info = response["data"].take();
    if !info["time"]["archived"].is_null() || !info["revert"].is_null() {
        return Err("Choose an active session without a pending undo.".into());
    }
    Ok(info)
}

fn action(value: &Value, owner: &str) -> Result<Value> {
    if value["type"] != "prompt" {
        return Err(
            "Local automations accept text prompts only. Unattended shell and code execution are disabled.".into()
        );
    }
    let text = value["prompt"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 16 * 1024)
        .ok_or("Enter a prompt of up to 16 KiB.")?;
    if crate::session::contains_secret(text) {
        return Err("Remove credentials from the automation prompt.".into());
    }
    let to = match value.get("to") {
        None => json!({"session":owner}),
        Some(to) if to["session"].as_str().is_some() && to.get("model").is_none() && to.get("subagent").is_none() => {
            json!({"session":to["session"]})
        }
        Some(to) if matches!(to["subagent"].as_str(), Some("plan" | "build")) && to.get("session").is_none() => {
            let mut destination = json!({"subagent":to["subagent"]});
            if let Some(model) = to.get("model") {
                selection(model)?;
                destination["model"] = model.clone();
            }
            destination
        }
        _ => return Err("Choose a session or a plan/build subagent as the destination.".into()),
    };
    Ok(json!({"type":"prompt","prompt":text,"to":to}))
}

fn selection(value: &Value) -> Result<Value> {
    let invalid = "Use provider/model or provider/model#variant.";
    let (provider, rest) = value.as_str().and_then(|v| v.split_once('/')).ok_or(invalid)?;
    let (model, variant) = match rest.split_once('#') {
        Some((id, variant)) if !variant.is_empty() && !variant.contains('#') => (id, Some(variant)),
        Some(_) => return Err(invalid.into()),
        None => (rest, None),
    };
    if provider.is_empty() || model.is_empty() {
        return Err(invalid.into());
    }
    let mut result = json!({"providerID":provider,"id":model});
    if let Some(variant) = variant {
        result["variant"] = json!(variant);
    }
    Ok(result)
}

fn checked_name(input: &Value) -> Result<&str> {
    input
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 240 && !v.chars().any(char::is_control))
        .ok_or_else(|| "Use a short, single-line automation name.".to_owned())
}

fn schedule(info: &mut Value, body: &Value, time: u64) -> Result<()> {
    if body.get("timeout").is_some_and(|v| v != false) {
        return Err("Prompt timers do not support a timeout.".into());
    }
    if let Some(trigger) = body.get("trigger") {
        let next = timer::next(trigger, time)?;
        info["tz"] = json!(trigger["tz"].as_str().unwrap_or("local"));
        info["trigger"] = trigger.clone();
        info["nextDueAt"] = json!(next);
        if info["status"] == "done" {
            info["status"] = json!("active");
        }
    }
    if let Some(value) = body.get("expires") {
        if value == false {
            info.as_object_mut().unwrap().remove("expires");
        } else {
            let zone = timer::zone(&info["trigger"])?;
            info["expires"] = json!(timer::instant(value.as_str().ok_or("Invalid expiration time.")?, zone, time)?);
        }
    }
    if let Some(until) = info["expires"].as_u64()
        && info["nextDueAt"].as_u64().is_some_and(|next| next >= until)
    {
        return Err("The automation would expire before its first run.".into());
    }
    if let Some(name) = body.get("name") {
        info["name"] = json!(checked_name(name)?);
    }
    if let Some(state) = body.get("state") {
        info["state"] = state.clone();
    }
    Ok(())
}

async fn prepare(app: &Arc<App>, body: &Value, previous: Option<&Entry>, draft: bool) -> Result<(Entry, Value)> {
    let serialized = body.to_string();
    if serialized.len() > 32 * 1024 || crate::session::contains_secret(&serialized) {
        return Err("Keep automations under 32 KiB and remove any credentials.".into());
    }
    let owner = previous
        .map(|row| &row.info["sessionID"])
        .or_else(|| body.get("sessionID"))
        .unwrap_or(&body["action"]["to"]["session"])
        .as_str()
        .ok_or("A prompt automation needs a destination session.")?;
    let source = session(app, owner).await?;
    let time = now();
    let mut info = match previous {
        Some(row) => row.info.clone(),
        None => {
            checked_name(&body["name"])?;
            if body.get("trigger").is_none() {
                return Err("An automation needs a trigger.".into());
            }
            json!({"id":id("aut"), "sessionID":owner,"projectID":source["projectID"],
            "directory":source["location"]["directory"],"status":if draft {"paused"} else {"active"},
            "time":{"created":time,"updated":time},"runCount":0})
        }
    };
    let target = action(body.get("action").unwrap_or(&info["action"]), owner)?;
    let mut destination = match target["to"]["session"].as_str() {
        Some(sid) if sid != owner => session(app, sid).await?,
        _ => source,
    };
    if let Some(raw) = target["to"].get("model") {
        destination["model"] = selection(raw)?;
    }
    let dir = Path::new(destination["location"]["directory"].as_str().ok_or(CHANGED)?);
    if !dir.is_dir()
        || destination["projectID"] != info["projectID"]
        || crate::routes::project(dir)["id"] != info["projectID"]
    {
        return Err("A target session must be in the same project.".into());
    }
    if let Some(raw) = body.get("directory") {
        let path = Path::new(raw.as_str().ok_or("Invalid directory.")?);
        if !path.is_absolute() || !path.is_dir() || crate::routes::project(path)["id"] != info["projectID"] {
            return Err("The automation directory must belong to the session project.".into());
        }
    }
    if !destination["model"].is_object() {
        return Err("Select a model with /models before scheduling a prompt.".into());
    }
    info["action"] = target;
    schedule(&mut info, body, time)?;
    info["time"]["updated"] = json!(time);
    let target = Providers::verified(dir, &app.paths.data).await?.resolve(&destination["model"])?;
    target.guard.check(&info)?;
    let binding = binding(&destination, &target)?;
    if let Some(before) = previous
        && binding != before.binding
        && body.get("action").is_none()
    {
        return Err(CHANGED.into());
    }
    Ok((Entry { info, binding, claim: None }, destination["model"].take()))
}

fn add(dir: &Path, row: Entry) -> Result<Value> {
    change(dir, |rows| {
        let reply = row.info.clone();
        rows.push(row);
        Ok(reply)
    })
}

pub(crate) async fn command(app: &Arc<App>, sid: &str, body: &Value) -> Result<Value> {
    if ["files", "skills", "agents"]
        .iter()
        .any(|k| !body[k].is_null() && !body[k].as_array().is_some_and(Vec::is_empty))
    {
        return Err("Remove attachments. Scheduled prompts use text only.".into());
    }
    let text = body["text"].as_str().ok_or(USAGE)?.trim();
    let (when, prompt) = text.split_once('|').ok_or(USAGE)?;
    let (kind, value) = when.trim().split_once(' ').ok_or(USAGE)?;
    let trigger = match kind {
        "at" => json!({"type":"at","at":value.trim()}),
        "in" => json!({"type":"at","at":when.trim()}),
        "every" => json!({"type":"every","every":value.trim()}),
        "cron" => json!({"type":"cron","cron":value.trim()}),
        _ => return Err(USAGE.into()),
    };
    let name: String = prompt.trim().lines().next().ok_or(USAGE)?.chars().take(54).collect();
    let draft =
        json!({"name":name,"sessionID":sid,"trigger":trigger,"action":{"type":"prompt","prompt":prompt.trim()}});
    let (row, model) = prepare(app, &draft, None, true).await?;
    let location = json!({"directory":row.info["directory"]});
    let label = format!(
        "{}/{}#{}",
        model["providerID"].as_str().unwrap_or("?"),
        model["id"].as_str().unwrap_or("?"),
        model["variant"].as_str().unwrap_or("default")
    );
    add(&app.paths.data, row)?;
    app.changed(
        "tui.toast.show",
        &location,
        json!({
            "title":"Automation saved paused", "duration":10000, "variant":"info",
            "message":format!("{label} may be billed per run. Press Space in /automations to enable.")
        }),
    );
    Ok(Value::Null)
}

fn expired(row: &Value, time: u64) -> bool {
    row["expires"].as_u64().is_some_and(|end| end <= time)
}

fn due(row: &Value, time: u64) -> bool {
    row["status"] == "active" && row["nextDueAt"].as_u64().is_some_and(|due| due <= time)
}

fn lookup<'a>(rows: &'a mut [Entry], key: &str) -> Result<&'a mut Entry> {
    rows.iter_mut().find(|entry| entry.info["id"] == key).ok_or_else(|| MISSING.to_string())
}

fn claim(row: &mut Entry, time: u64, manual: bool) -> Result<Entry> {
    let info = &mut row.info;
    if row.claim.is_some() || info["status"] != "active" || expired(info, time) || !manual && !due(info, time) {
        return Err("This automation is paused, expired, completed or busy.".into());
    }
    // Skip missed repetitions. Never burst through a backlog after sleep or restart.
    if !manual {
        if info["trigger"]["type"] == "at" {
            info["status"] = json!("done");
            info.as_object_mut().unwrap().remove("nextDueAt");
        } else {
            info["nextDueAt"] = json!(timer::next(&info["trigger"], time)?);
        }
    }
    row.claim = Some(time);
    info["time"]["updated"] = json!(time);
    info["running"] = json!(true);
    Ok(row.clone())
}

async fn deliver(app: &Arc<App>, row: &Entry) -> Result<String> {
    let info = &row.info;
    let source = info["sessionID"].as_str().ok_or(CHANGED)?;
    let action = action(&info["action"], source)?;
    let owner = session(app, source).await?;
    if owner["projectID"] != info["projectID"] || owner["location"]["directory"] != info["directory"] {
        return Err(CHANGED.into());
    }
    let dir = Path::new(info["directory"].as_str().ok_or(CHANGED)?);
    if !dir.is_dir() || crate::routes::project(dir)["id"] != info["projectID"] {
        return Err(CHANGED.into());
    }
    let mut destination = action["to"]["session"].as_str().unwrap_or(source).to_owned();
    let mut summary = "Prompted";
    if let Some(agent) = action["to"]["subagent"].as_str() {
        let model = match action["to"].get("model") {
            None => owner["model"].clone(),
            Some(value) => selection(value)?,
        };
        // Never open an existing, predictable child transcript by mistake.
        destination = id("ses");
        let body = json!({"id":destination, "parentID":source, "model":model, "agent":agent,"title":info["name"]});
        crate::session::route(app, "POST", &[], &Query::new(), body, owner["location"].clone()).await?;
        summary = "Started subagent";
    }
    let body = json!({"text":action["prompt"],"delivery":"queue","_automation":row.binding});
    crate::session::route(app, "POST", &[&destination, "prompt"], &Query::new(), body, Value::Null).await?;
    Ok(format!("{summary} {destination}"))
}

fn finish(row: &mut Entry, result: Result<String>, time: u64) {
    let info = &mut row.info;
    info["time"]["updated"] = json!(time);
    info["running"] = json!(false);
    info["lastRunAt"] = json!(time);
    row.claim = None;
    match result {
        Ok(summary) => {
            info["runCount"] = json!(info["runCount"].as_u64().unwrap_or(0).saturating_add(1));
            info["lastOutcome"] = json!("fired");
            info["lastOutput"] = json!(summary);
        }
        Err(_) => {
            // No provider or filesystem error body is persisted.
            info["status"] = json!("paused");
            info["lastOutcome"] = json!("failed");
            info["lastOutput"] = json!(
                "Prompt not delivered. Check the session, project, connection and model. Review before resuming."
            );
        }
    }
}

async fn run(app: &Arc<App>, key: &str, manual: bool) -> Result<Value> {
    let dir = &app.paths.data;
    let row = change(dir, |rows| claim(lookup(rows, key)?, now(), manual))?;
    let result = deliver(app, &row).await;
    change(dir, |rows| {
        let current = lookup(rows, key)?;
        if current.claim != row.claim {
            return Err("Automation changed during this run.".into());
        }
        finish(current, result, now());
        Ok(current.info.clone())
    })
}

fn maintain(row: &mut Entry, time: u64) -> bool {
    if row.claim.is_some_and(|claimed| time.saturating_sub(claimed) > 5 * timer::MINUTE) {
        finish(row, Err("Interrupted".into()), time);
        return true;
    }
    if row.claim.is_none() && row.info["status"] != "done" && expired(&row.info, time) {
        row.info["status"] = json!("done");
        row.info["lastOutcome"] = json!("expired");
        row.info["time"]["updated"] = json!(time);
        row.info.as_object_mut().unwrap().remove("nextDueAt");
        return true;
    }
    false
}

fn list(dir: &Path) -> Result<Vec<Entry>> {
    let mut rows = load(dir)?;
    let time = now();
    if rows.iter_mut().any(|row| maintain(row, time)) {
        return change(dir, |entries| {
            for entry in entries.iter_mut() {
                maintain(entry, time);
            }
            Ok(entries.clone())
        });
    }
    Ok(rows)
}

pub(crate) fn start(app: &Arc<App>) {
    let app = Arc::downgrade(app);
    tokio::spawn(async move {
        let mut last_file = None;
        let mut refresh_at = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let Some(app) = app.upgrade() else { break };
            let time = now();
            // Avoid decoding inactive timers on every tick. Another process may
            // edit the file, so also check its modification time before sleeping.
            let Ok(meta) = app.paths.data.join(FILE).symlink_metadata() else { continue };
            let file = meta.modified().ok().map(|modified| (modified, meta.len()));
            if file.is_some() && file == last_file && time < refresh_at {
                continue;
            }
            let Ok(rows) = list(&app.paths.data) else { continue };
            last_file = file;
            refresh_at = rows
                .iter()
                .filter(|row| row.claim.is_none() && row.info["status"] == "active")
                .filter_map(|row| row.info["nextDueAt"].as_u64())
                .fold(time + timer::MINUTE, u64::min);
            if let Some(id) = rows
                .iter()
                .find(|row| row.claim.is_none() && due(&row.info, time))
                .and_then(|row| row.info["id"].as_str())
            {
                let _ = run(&app, id, false).await;
            }
        }
    });
}

fn toggle(row: &mut Entry, pause: bool, time: u64) -> Result<Value> {
    let info = &mut row.info;
    if info["status"] == "done" || expired(info, time) {
        return Err("The automation has completed or expired.".into());
    }
    if pause {
        info["status"] = json!("paused");
    } else if info["status"] == "paused" {
        info["nextDueAt"] = if info["trigger"]["type"] == "at" {
            json!(info["nextDueAt"].as_u64().unwrap_or(time).max(time))
        } else {
            json!(timer::next(&info["trigger"], time)?)
        };
        info["status"] = json!("active");
    }
    info["time"]["updated"] = json!(time);
    Ok(info.clone())
}

pub(crate) async fn route(app: &Arc<App>, method: &str, rest: &[&str], q: &Query, body: Value) -> Result<Value> {
    let dir = &app.paths.data;
    let value = match (method, rest) {
        ("GET", []) => {
            let project = q.get("directory").map(|text| crate::routes::project(Path::new(text)));
            let items = list(dir)?
                .into_iter()
                .map(|row| row.info)
                .filter(|item| project.as_ref().is_none_or(|p| p["id"] == item["projectID"]))
                .filter(|item| q.get("sessionID").is_none_or(|sid| item["sessionID"] == sid.as_str()))
                .collect();
            Value::Array(items)
        }
        ("POST", []) => add(dir, prepare(app, &body, None, false).await?.0)?,
        ("GET", [key]) => lookup(&mut list(dir)?, key)?.info.clone(),
        ("PATCH", [key]) => {
            let before = lookup(&mut list(dir)?, key)?.clone();
            let (after, _) = prepare(app, &body, Some(&before), false).await?;
            change(dir, |rows| {
                let row = lookup(rows, key)?;
                if row.claim.is_some() || row.info != before.info {
                    return Err("Automation changed. Reopen /automations and try again.".into());
                }
                *row = after;
                Ok(row.info.clone())
            })?
        }
        ("POST", [key, "run"]) => run(app, key, true).await?,
        ("POST", [key, op @ ("pause" | "resume")]) => {
            change(dir, |rows| toggle(lookup(rows, key)?, *op == "pause", now()))?
        }
        ("DELETE", [key]) => {
            change(dir, |rows| {
                let pos = rows.iter().position(|item| item.info["id"] == *key).ok_or(MISSING)?;
                rows.remove(pos);
                Ok(())
            })?;
            return Ok(Value::Null);
        }
        _ => return Err("Unknown automation route".into()),
    };
    Ok(json!({"data":value}))
}

#[cfg(test)]
mod tests;
