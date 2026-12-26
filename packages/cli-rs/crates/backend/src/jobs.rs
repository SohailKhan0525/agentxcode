//! User-initiated terminal commands and service-local background jobs.
//! This route is never a model tool. Commands run with the user's OS rights,
//! without a shell interpreter or inherited model credentials.

use crate::service::{App, Query, Result, id, now};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;

const MAX_BYTES: usize = 64 * 1024;
const DISABLED: &str = "To run your own commands with OS permissions, start AgentXCode with AGENTXCODE_ALLOW_JOBS=1.";
static JOBS: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());

struct Job {
    id: String,
    sid: Option<String>,
    foreground: bool,
    dir: PathBuf,
    info: Mutex<Value>,
    output: Mutex<Output>,
    cancel: CancellationToken,
    done: AtomicBool,
    removed: AtomicBool,
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Output {
    fn add(&mut self, data: &[u8]) {
        let count = data.len().min(MAX_BYTES - self.bytes.len());
        self.bytes.extend_from_slice(&data[..count]);
        self.truncated |= data.len() > count;
    }

    fn page(&self, cursor: usize, limit: usize) -> Value {
        // Scan the whole capture before slicing. Splitting a key across
        // cursor pages must not make the stored output visible.
        if crate::session::contains_secret(&String::from_utf8_lossy(&self.bytes)) {
            return json!({"output":"[Output hidden because it may contain credentials.]",
                "cursor": self.bytes.len(), "size":self.bytes.len(), "truncated":true});
        }
        let start = cursor.min(self.bytes.len());
        let end = self.bytes.len().min(start.saturating_add(limit));
        let mut output = String::from_utf8_lossy(&self.bytes[start..end]).into_owned();
        output.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
        json!({"output":output,"cursor":end,"size":self.bytes.len(),"truncated":self.truncated || end < self.bytes.len()})
    }
}

impl Job {
    fn running(&self) -> bool {
        !self.done.load(Ordering::Acquire)
    }

    fn matches_session(&self, sid: &str) -> bool {
        self.sid.as_deref() == Some(sid)
    }

    fn summary(&self) -> Value {
        let info = self.info.lock().unwrap();
        let status = match info["status"].as_str() {
            Some("running") => "running",
            Some("killed") => "cancelled",
            Some("exited") if info["exit"] == 0 => "completed",
            _ => "error",
        };
        json!({"id":self.id, "kind":"shell","sessionID":self.sid,"shellID":self.id,"command":info["command"],
            "status":status,"time":info["time"],"persistent":false})
    }

    fn notify(&self, app: &App, name: &str, data: Value) {
        let location = json!({"directory":self.dir});
        app.changed(name, &location, data);
        if self.sid.is_some() {
            app.changed("experimental.job.updated", &location, json!({"info":self.summary()}));
        }
    }

    fn finish(&self, app: &App, status: &str, exit: Option<i32>) {
        let info = {
            let mut info = self.info.lock().unwrap();
            info["status"] = json!(status);
            info["time"]["completed"] = json!(now());
            if let Some(exit) = exit {
                info["exit"] = json!(exit);
            }
            info.clone()
        };
        if self.foreground
            && let Some(sid) = self.sid.as_deref()
        {
            let output = self.output.lock().unwrap().page(0, MAX_BYTES);
            // A concurrent deletion can make the session unavailable.
            let _ = crate::session::shell_event(app, sid, &info, Some(output));
        }
        self.done.store(true, Ordering::Release);
        self.notify(app, "shell.exited", json!({"id":self.id,"status":status,"exit":exit}));
        if self.removed.load(Ordering::Acquire) {
            JOBS.lock().unwrap().retain(|job| job.id != self.id);
        }
    }
}

pub fn busy(sid: &str) -> bool {
    JOBS.lock().unwrap().iter().any(|job| job.foreground && job.matches_session(sid) && job.running())
}

pub fn interrupt(sid: &str) -> bool {
    let jobs = JOBS.lock().unwrap();
    if let Some(job) = jobs.iter().find(|job| job.foreground && job.matches_session(sid) && job.running()) {
        job.cancel.cancel();
        return true;
    }
    false
}

pub fn end_session(sid: &str) {
    JOBS.lock().unwrap().retain(|job| {
        if job.matches_session(sid) {
            job.cancel.cancel();
            return false;
        }
        true
    });
}

// Split a direct command into argv. Quoted text remains literal, including
// Windows paths. Never reinterpret pipes, expansion, redirects or chaining.
fn arguments(command: &str) -> Result<Vec<String>> {
    const BAD: &str = "Use a single executable with arguments. Quote spaces and omit shell operators.";
    if command.len() > 4096 || command.chars().any(char::is_control) {
        return Err(BAD.into());
    }
    let mut args = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    for c in command.chars() {
        if let Some(delimiter) = quote {
            if c == delimiter {
                quote = None;
            } else {
                word.push(c);
            }
        } else if matches!(c, '\'' | '"') {
            quote = Some(c);
            started = true;
        } else if c.is_whitespace() {
            if started {
                args.push(std::mem::take(&mut word));
                started = false;
            }
        } else if matches!(c, ';' | '|' | '&' | '>' | '<' | '`' | '$') {
            return Err(BAD.into());
        } else {
            word.push(c);
            started = true;
        }
    }
    if started {
        args.push(word);
    }
    if quote.is_some() || args.first().is_none_or(String::is_empty) || args.len() > 128 {
        return Err(BAD.into());
    }
    Ok(args)
}

fn command(line: &str, cwd: &Path) -> Result<Command> {
    if crate::session::contains_secret(line) {
        return Err("Remove credentials from the command before running it.".into());
    }
    let args = arguments(line)?;
    let exe = Path::new(&args[0]);
    // Resolve names using absolute PATH entries only. In particular, avoid
    // Windows' implicit current-directory lookup and automatic batch shell.
    let search = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&search).filter(|p| p.is_absolute()).collect::<Vec<_>>();
    let roots = if exe.components().count() > 1 || exe.is_absolute() { vec![cwd.to_path_buf()] } else { dirs.clone() };
    #[cfg(windows)]
    if exe.extension().is_some_and(|v| !v.eq_ignore_ascii_case("exe")) {
        return Err("Windows jobs require an executable file (.exe).".into());
    }
    let exe = roots
        .into_iter()
        .map(|root| {
            let path = root.join(exe);
            #[cfg(windows)]
            if path.extension().is_none() {
                return path.with_extension("exe");
            }
            path
        })
        .find(|path| path.is_file())
        .ok_or("Executable not found. Check the command and PATH.")?;
    let mut command = Command::new(exe);
    command
        .args(&args[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .kill_on_drop(true);
    if let Ok(path) = std::env::join_paths(dirs) {
        command.env("PATH", path);
    }
    for key in ["HOME", "TMPDIR", "TMP", "TEMP", "LANG", "USERPROFILE", "SystemRoot", "PREFIX", "LOCALAPPDATA"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    Ok(command)
}

async fn drain(job: &Job, mut stream: impl AsyncRead + Unpin) -> std::io::Result<()> {
    let mut buf = [0; 4096];
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        job.output.lock().unwrap().add(&buf[..n]);
    }
}

async fn supervise(job: &Job, mut child: tokio::process::Child, timeout: Duration) -> (&'static str, Option<i32>) {
    let out = child.stdout.take().expect("piped");
    let err = child.stderr.take().expect("piped");
    let status = tokio::select! {
        _ = job.cancel.cancelled() => "killed",
        _ = tokio::time::sleep(timeout) => "timeout",
        result = async { tokio::try_join!(child.wait(),drain(job,out),drain(job,err)) } => {
            if let Ok((status,(),())) = result {
                return ("exited",status.code());
            }
            "killed"
        }
    };
    let _ = child.kill().await;
    (status, None)
}

fn start(app: &Arc<App>, dir: &Path, body: &Value, session: Option<&str>) -> Result<Value> {
    if std::env::var("AGENTXCODE_ALLOW_JOBS").as_deref() != Ok("1") {
        return Err(DISABLED.into());
    }
    let line = body["command"].as_str().ok_or("Missing command.")?;
    let sid = session.or_else(|| body["metadata"]["sessionID"].as_str());
    let dir = match sid {
        Some(sid) => app.sessions.directory(sid)?,
        None => dir.to_path_buf(),
    };
    let root = opencode_util::path::realpath(&dir).ok_or("Unavailable project directory.")?;
    let cwd = opencode_util::path::realpath(&root.join(body["cwd"].as_str().unwrap_or("")))
        .filter(|p| p.starts_with(&root) && p.is_dir())
        .ok_or("Job directory must be inside the project.")?;
    let mut cmd = command(line, &cwd)?;
    let timeout = Duration::from_millis(body["timeout"].as_u64().unwrap_or(600_000).clamp(1, 3_600_000));
    let id = id("shl");
    let info = json!({"id":id,"command":line,"status":"running","cwd":cwd,"shell":"direct","file":"",
        "metadata":{"sessionID":sid,"background":session.is_none()},"time":{"started":now()}});
    let job = Arc::new(Job {
        id,
        sid: sid.map(str::to_owned),
        foreground: session.is_some(),
        dir,
        info: Mutex::new(info.clone()),
        output: Mutex::new(Output::default()),
        cancel: CancellationToken::new(),
        done: AtomicBool::new(false),
        removed: AtomicBool::new(false),
    });
    {
        let mut jobs = JOBS.lock().unwrap();
        if jobs.iter().filter(|job| job.running()).count() >= 8 {
            return Err("Eight jobs are already running. Wait for one to finish or cancel it.".into());
        }
        if let Some(sid) = session
            && jobs.iter().any(|j| j.foreground && j.matches_session(sid) && j.running())
        {
            return Err("A command is already running for this session.".into());
        }
        if jobs.len() >= 32
            && let Some(index) = jobs.iter().position(|job| !job.running())
        {
            jobs.remove(index);
        }
        jobs.push(job.clone());
    }
    if let Some(sid) = session
        && let Err(error) = crate::session::shell_event(app, sid, &info, None)
    {
        JOBS.lock().unwrap().retain(|j| j.id != job.id);
        return Err(error);
    }
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(_) => {
            job.output.lock().unwrap().add(b"Unable to launch the executable.");
            job.finish(app, "exited", Some(127));
            return Err("Unable to launch the executable.".into());
        }
    };
    let info = {
        let mut value = job.info.lock().unwrap();
        value["pid"] = json!(child.id());
        value.clone()
    };
    job.notify(app, "shell.created", json!({"info":info}));
    let response = if session.is_some() { Value::Null } else { json!({"location":{"directory":job.dir},"data":info}) };
    let app = app.clone();
    tokio::spawn(async move {
        let (status, exit) = supervise(&job, child, timeout).await;
        job.finish(&app, status, exit);
    });
    Ok(response)
}

pub fn route(app: &Arc<App>, method: &str, parts: &[&str], q: &Query, body: &Value, dir: &Path) -> Result<Value> {
    let located = |data: Value| Ok(json!({"location":{"directory":dir},"data":data}));
    let all =
        || JOBS.lock().unwrap().iter().filter(|job| !job.removed.load(Ordering::Acquire)).cloned().collect::<Vec<_>>();
    let find = |id: &str| all().into_iter().find(|job| job.id == id).ok_or("Unknown shell job");
    match (method, parts) {
        ("POST", ["api", "session", sid, "shell"]) => start(app, dir, body, Some(sid)),
        ("POST", ["api", "shell"]) => start(app, dir, body, None),
        ("GET", ["api", "shell"]) => located(Value::Array(
            all()
                .iter()
                .filter(|job| job.running() && job.dir == dir)
                .map(|job| job.info.lock().unwrap().clone())
                .collect(),
        )),
        ("GET", ["api", "shell", id]) => located(find(id)?.info.lock().unwrap().clone()),
        ("GET", ["api", "shell", id, "output"]) => {
            let cursor = q.get("cursor").and_then(|s| s.parse().ok()).unwrap_or(0);
            let limit = q.get("limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(MAX_BYTES).clamp(1, MAX_BYTES);
            located(find(id)?.output.lock().unwrap().page(cursor, limit))
        }
        ("GET", ["api", "experimental", "job"]) => {
            let rows = all()
                .iter()
                .filter(|job| job.sid.is_some())
                .map(|job| job.summary())
                .filter(|row| {
                    ["sessionID", "kind", "status"]
                        .iter()
                        .all(|key| q.get(*key).is_none_or(|value| row[*key] == value.as_str()))
                })
                .collect::<Vec<_>>();
            Ok(json!({"data":rows}))
        }
        ("POST", ["api", "experimental", "job", id, "cancel"]) | ("DELETE", ["api", "shell", id]) => {
            let job = find(id)?;
            job.cancel.cancel();
            if method == "DELETE" {
                job.removed.store(true, Ordering::Release);
                if !job.running() {
                    JOBS.lock().unwrap().retain(|j| j.id != *id);
                }
                app.changed("shell.deleted", &json!({"directory":job.dir}), json!({"id":job.id}));
            }
            Ok(Value::Null)
        }
        _ => Err("Unknown job endpoint".into()),
    }
}
