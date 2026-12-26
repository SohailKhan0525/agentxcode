//! Unix terminal support. The child establishes its own controlling terminal
//! before executing an interactive shell. No project-supplied commands, shell
//! options, environment, or startup file paths are accepted by these routes.
use crate::service::{App, Query, Reply, Result, id, reply};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use hyper::{Request, Response, body::Incoming, upgrade};
use hyper_util::rt::TokioIo;
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    pty,
    termios::{Winsize, tcsetwinsize},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt, process::CommandExt},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::{io::unix::AsyncFd, process::Command, sync::watch};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::create_response,
        protocol::{Role, WebSocketConfig},
    },
};
use tokio_util::sync::CancellationToken;

const CAPACITY: usize = 128 * 1024;
const MISSING: &str = "Unknown terminal";
const DISABLED: &str = "Start the service with AGENTXCODE_TERMINAL=1 to enable local terminals.";
type Registry = BTreeMap<String, Arc<Pane>>;
static PANES: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

pub fn enabled() -> bool {
    std::env::var("AGENTXCODE_TERMINAL").as_deref() == Ok("1")
}

fn shell() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        let bash = PathBuf::from("/data/data/com.termux/files/usr/bin/bash");
        if bash.is_file() {
            return bash;
        }
        "/system/bin/sh".into()
    }
    #[cfg(not(target_os = "android"))]
    {
        "/bin/sh".into()
    }
}

pub fn run_child() -> io::Error {
    if let Err(error) = rustix::process::setsid().and_then(|_| rustix::process::ioctl_tiocsctty(io::stdin())) {
        return error.into();
    }
    std::process::Command::new(shell()).arg("-i").exec()
}

struct State {
    info: Value,
    output: VecDeque<u8>,
    tail: u64,
    ticket: Option<(String, Instant)>,
    controller: u64,
}

struct Pane {
    fd: AsyncFd<File>,
    session: String,
    state: Mutex<State>,
    change: watch::Sender<()>,
    stop: CancellationToken,
}

fn size(value: &Value) -> (u16, u16) {
    let cell = |key: &str, default: u64| value[key].as_u64().unwrap_or(default).clamp(1, 1000) as u16;
    (cell("cols", 80), cell("rows", 24))
}
fn resize(file: &File, (cols, rows): (u16, u16)) -> io::Result<()> {
    tcsetwinsize(file, Winsize { ws_col: cols, ws_row: rows, ws_xpixel: 0, ws_ypixel: 0 })?;
    Ok(())
}
impl State {
    fn push(&mut self, bytes: &[u8]) {
        self.output.extend(bytes);
        self.tail += bytes.len() as u64;
        self.output.drain(..self.output.len().saturating_sub(CAPACITY));
        self.info["output"] = json!({"head":self.tail-self.output.len() as u64,"tail":self.tail});
    }
    fn bytes(&self, cursor: u64) -> Vec<u8> {
        let start = self.tail - self.output.len() as u64;
        self.output.iter().skip(cursor.saturating_sub(start) as usize).copied().collect()
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes(0)).into_owned()
    }
}

fn descriptor() -> io::Result<(AsyncFd<File>, File)> {
    let flags = pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let flags = flags | pty::OpenptFlags::CLOEXEC;
    let fd = pty::openpt(flags)?;
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
    pty::grantpt(&fd)?;
    pty::unlockpt(&fd)?;
    let name = pty::ptsname(&fd, Vec::new())?;
    // A standalone service can be a session leader without a controlling
    // terminal. Only the PTY child may claim the slave after setsid.
    let slave = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NOCTTY.bits() as i32)
        .open(std::ffi::OsStr::from_bytes(name.as_bytes()))?;
    fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
    // SAFETY: The PTY master is owned solely by this AsyncFd. We borrow
    // the File only via get_ref, never replacing or closing its descriptor.
    #[allow(unsafe_code)]
    let master = unsafe { AsyncFd::register(File::from(fd)) }?;
    Ok((master, slave))
}

fn spawn(dir: &std::path::Path, dims: (u16, u16)) -> io::Result<(AsyncFd<File>, tokio::process::Child)> {
    let (master, slave) = descriptor()?;
    resize(master.get_ref(), dims)?;
    let mut command = Command::new(std::env::current_exe()?);
    #[cfg(target_os = "android")]
    if opencode_util::bundle::via_linker() {
        command.arg(
            opencode_util::bundle::executable().ok_or_else(|| io::Error::other("AgentXCode executable not found"))?,
        );
    }
    command.arg("--agentxcode-pty-child").current_dir(dir).env_clear();
    for key in ["PATH", "HOME", "LANG", "LC_ALL", "TMPDIR", "PREFIX", "USER", "LOGNAME"] {
        if let Some(v) = std::env::var_os(key) {
            command.env(key, v);
        }
    }
    let child = command
        .env("TERM", "xterm-256color")
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave)
        .kill_on_drop(true)
        .spawn()?;
    Ok((master, child))
}
fn create(app: &Arc<App>, sid: &str, body: &Value) -> Result<Value> {
    if !enabled() {
        return Err(DISABLED.into());
    }
    let dir = app.sessions.directory(sid)?;
    if body.get("command").is_some()
        || body["args"].as_array().is_some_and(|a| !a.is_empty())
        || body["env"].as_object().is_some_and(|o| !o.is_empty())
    {
        return Err("Use a default terminal and type the command in the pane.".into());
    }
    let mut list = PANES.lock().unwrap();
    if list.len() >= 8 {
        return Err("Close a terminal before opening another (limit 8).".into());
    }
    let dims = size(&body["size"]);
    let id = id("pty");
    let (fd, mut child) = spawn(&dir, dims).map_err(|e| format!("Cannot start terminal: {e}"))?;
    let info = json!({"id":id,"sessionID":sid,"title":"Terminal","command":shell(),"args":["-i"],"cwd":dir,
        "status":"running","pid":child.id(),"size":{"cols":dims.0,"rows":dims.1},"output":{"head":0,"tail":0}});
    let pane = Arc::new(Pane {
        fd,
        session: sid.into(),
        stop: CancellationToken::new(),
        change: watch::channel(()).0,
        state: Mutex::new(State { info: info.clone(), output: VecDeque::new(), tail: 0, ticket: None, controller: 0 }),
    });
    list.insert(id, pane.clone());
    let location = json!({"directory":dir});
    app.changed("persistent-pty.added", &location, json!({"sessionID":sid,"terminal":info}));
    let app = Arc::downgrade(app);
    tokio::spawn(async move {
        let status = tokio::select! {
            _=pane.stop.cancelled()=>{
                let _=child.kill().await;
                None
            }
            r=child.wait()=>r.ok().and_then(|s|s.code()),
            _=pane.read()=>{
                tokio::time::timeout(Duration::from_secs(1),child.wait()).await.ok().and_then(|s|s.ok()).and_then(|s|s.code())
            }
        };
        let mut state = pane.state.lock().unwrap();
        state.info["status"] = json!("exited");
        state.info["exitCode"] = json!(status);
        pane.change.send_replace(());
        if let Some(app) = app.upgrade().filter(|_| !pane.stop.is_cancelled()) {
            app.changed("persistent-pty.updated", &location, json!({"sessionID":pane.session,"terminal":state.info}));
        }
    });
    Ok(json!({"data":info}))
}
impl Pane {
    async fn read(&self) -> io::Result<()> {
        let mut buf = [0; 8192];
        loop {
            let n = self.fd.async_io(tokio::io::Interest::READABLE, |mut f| f.read(&mut buf)).await?;
            if n == 0 {
                return Ok(());
            }
            self.state.lock().unwrap().push(&buf[..n]);
            self.change.send_replace(());
            tokio::task::yield_now().await;
        }
    }
    fn resize(&self, dims: (u16, u16)) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        if size(&state.info["size"]) != dims {
            resize(self.fd.get_ref(), dims).map_err(|e| e.to_string())?;
            state.info["size"] = json!({"cols":dims.0,"rows":dims.1});
            self.change.send_replace(());
        }
        Ok(())
    }
}
pub fn end_session(sid: &str) {
    PANES.lock().unwrap().retain(|_, pane| {
        if pane.session != sid {
            return true;
        }
        pane.stop.cancel();
        false
    });
}
pub fn route(app: &Arc<App>, method: &str, parts: &[&str], body: &Value) -> Result<Value> {
    if let ["api", "experimental", "session", sid, "terminal", rest @ ..] = parts {
        if method == "POST" && rest.is_empty() {
            return create(app, sid, body);
        }
        if method != "GET" {
            return Err(MISSING.into());
        }
        let list = PANES.lock().unwrap();
        let mut panes = list.values().filter(|p| p.session == *sid);
        if rest == ["read"] {
            let Some(pane) = panes.next_back() else { return Ok(json!({"data":null})) };
            let s = pane.state.lock().unwrap();
            let mut screen = s.info["size"].clone();
            screen["text"] = json!(s.text());
            screen["cursor"] = json!({"x":0,"y":0});
            return Ok(
                json!({"data":{"ptyID":s.info["id"],"title":s.info["title"],"cwd":s.info["cwd"],"screen":screen}}),
            );
        }
        return Ok(json!({"data":panes.map(|p|p.state.lock().unwrap().info.clone()).collect::<Vec<_>>() }));
    }
    let ["api", "experimental", "persistent-pty", pid, rest @ ..] = parts else { return Err(MISSING.into()) };
    let mut list = PANES.lock().unwrap();
    if method == "POST" && *pid == "shutdown" {
        for (_, p) in std::mem::take(&mut *list) {
            p.stop.cancel();
        }
        return Ok(Value::Null);
    }
    let pane = list.get(*pid).ok_or(MISSING)?.clone();
    if method == "DELETE" && rest.is_empty() {
        list.remove(*pid);
        pane.stop.cancel();
        let dir = pane.state.lock().unwrap().info["cwd"].clone();
        app.changed("persistent-pty.removed", &json!({"directory":dir}), json!({"sessionID":pane.session,"ptyID":pid}));
        return Ok(Value::Null);
    }
    drop(list);
    if method == "PUT" && rest.is_empty() && body["size"].is_object() {
        pane.resize(size(&body["size"]))?;
    }
    let mut s = pane.state.lock().unwrap();
    match (method, rest) {
        ("GET", []) => Ok(json!({"data":s.info})),
        ("PUT", []) => {
            if let Some(text) = body["title"].as_str() {
                if text.len() > 160 || text.chars().any(char::is_control) {
                    return Err("Invalid terminal title".into());
                }
                s.info["userTitle"] = json!(text);
            }
            Ok(json!({"data":s.info}))
        }
        ("GET", ["snapshot"]) => Ok(json!({"data":{"info":s.info,"checkpoint":STANDARD.encode(s.bytes(0)),
                 "text":s.text(),"cursor":{"x":0,"y":0}}})),
        ("POST", ["connect-token"]) => {
            let ticket = format!("{:032x}", rand::random::<u128>());
            s.ticket = Some((ticket.clone(), Instant::now()));
            Ok(json!({"data":{"ticket":ticket,"expires_in":15}}))
        }
        _ => Err(MISSING.into()),
    }
}

type Socket = WebSocketStream<TokioIo<upgrade::Upgraded>>;
async fn send(socket: &mut Socket, msg: Message) -> Option<()> {
    tokio::time::timeout(Duration::from_secs(10), socket.send(msg)).await.ok()?.ok()
}
async fn control(socket: &mut Socket, data: Value) -> Option<()> {
    send(socket, Message::text(data.to_string())).await
}
async fn interact(pane: Arc<Pane>, mut ws: Socket, mut cursor: u64) -> Option<()> {
    let mut changes = pane.change.subscribe();
    let controller = rand::random::<u64>();
    let info = {
        let mut s = pane.state.lock().unwrap();
        s.controller = controller;
        s.info.clone()
    };
    pane.change.send_replace(());
    let mut dims = size(&info["size"]);
    control(&mut ws, json!({"type":"attached","info":info,"inputProtocol":1,"role":"controller"})).await?;
    let mut first = true;
    loop {
        let (output, exited, code, updated) = {
            let s = pane.state.lock().unwrap();
            if s.controller != controller || cursor > s.tail {
                return None;
            }
            let bytes = s.bytes(cursor);
            cursor = s.tail;
            (bytes, s.info["status"] == "exited", s.info["exitCode"].clone(), size(&s.info["size"]))
        };
        if dims != updated {
            dims = updated;
            let checkpoint = STANDARD.encode(pane.state.lock().unwrap().bytes(0));
            control(&mut ws, json!({"type":"resized","cols":dims.0,"rows":dims.1,"checkpoint":checkpoint})).await?;
        } else if !output.is_empty() {
            send(&mut ws, Message::binary(output)).await?;
        }
        if first {
            control(&mut ws, json!({"type":"replay_complete"})).await?;
            first = false;
        }
        if exited {
            return control(&mut ws, json!({"type":"exited","exitCode":code})).await;
        }
        tokio::select! {
            _=pane.stop.cancelled()=>return None,
            r=changes.changed()=>r.ok()?,
            next=ws.next()=>{
                let data=match next?.ok()? {
                    Message::Binary(d)=>d,
                    Message::Ping(_)|Message::Pong(_)=>continue,
                    _=>return None
                };
                if data.len()<5 || data[0]>1 || pane.state.lock().unwrap().controller!=controller{return None}
                let dims=(u16::from_be_bytes([data[1],data[2]]).clamp(1,1000),u16::from_be_bytes([data[3],data[4]]).clamp(1,1000));
                pane.resize(dims).ok()?;
                if data[0]==1{
                    let mut bytes=&data[5..];
                    while !bytes.is_empty(){
                        let n=tokio::time::timeout(Duration::from_secs(5),pane.fd.async_io(tokio::io::Interest::WRITABLE,|mut f|f.write(bytes))).await.ok()?.ok()?;
                        if n==0{return None}
                        bytes=&bytes[n..];
                    }
                }
            }
        }
    }
}

pub fn connect(mut req: Request<Incoming>) -> Reply {
    let denied = || reply(401, json!({"message":"Invalid or expired terminal ticket"}));
    let Some(key) =
        req.uri().path().strip_prefix("/api/experimental/persistent-pty/").and_then(|s| s.strip_suffix("/connect"))
    else {
        return denied();
    };
    let q =
        url::form_urlencoded::parse(req.uri().query().unwrap_or_default().as_bytes()).into_owned().collect::<Query>();
    let Some(pane) = PANES.lock().unwrap().get(key).cloned() else { return denied() };
    let upgraded = upgrade::on(&mut req);
    let Ok(response) = create_response(&req.map(|_| ())) else { return denied() };
    let Some(ticket) = q.get("ticket") else { return denied() };
    {
        let mut s = pane.state.lock().unwrap();
        if !s.ticket.as_ref().is_some_and(|(t, start)| t == ticket && start.elapsed() < Duration::from_secs(15)) {
            return denied();
        }
        s.ticket = None;
    }
    let cursor = q.get("cursor").and_then(|s| s.parse().ok()).unwrap_or(0);
    tokio::spawn(async move {
        if let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(5), upgraded).await {
            let config = WebSocketConfig::default().max_message_size(Some(65536)).max_frame_size(Some(65536));
            let ws = WebSocketStream::from_raw_socket(TokioIo::new(conn), Role::Server, Some(config)).await;
            let _ = interact(pane, ws, cursor).await;
        }
    });
    Response::from_parts(response.into_parts().0, reply(204, Value::Null).into_body())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_is_bounded_and_resumes_at_byte_offsets() {
        let mut s = State { info: json!({}), output: VecDeque::new(), tail: 0, ticket: None, controller: 0 };
        s.push(&vec![65; CAPACITY]);
        s.push(b"abc");
        assert_eq!(s.bytes(0).len(), CAPACITY);
        assert_eq!(s.bytes(CAPACITY as u64), b"abc");
        assert_eq!(s.info["output"]["head"], 3);
    }
}
