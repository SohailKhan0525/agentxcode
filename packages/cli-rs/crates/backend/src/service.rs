//! Private, authenticated loopback HTTP service. A standalone server dies with
//! the client's stdin lease. Managed clients share one registration per channel.
use crate::routes;
use crate::session::Sessions;
use base64::Engine;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response,
    body::{Frame, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use opencode_local::{channel::Channels, paths::Paths, registration::Files};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, broadcast, oneshot};
use tokio_util::sync::CancellationToken;

pub type Query = HashMap<String, String>;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub type Reply = Response<UnsyncBoxBody<Bytes, Infallible>>;
pub type Result<T> = std::result::Result<T, String>;
pub struct App {
    pub paths: Paths,
    pub cwd: PathBuf,
    pub url: String,
    pub sessions: Sessions,
    pub signin: crate::signin::Attempts,
    pub pairing: crate::pair::Pairing,
    pub events: broadcast::Sender<Bytes>,
    auth: String,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

pub fn id(prefix: &str) -> String {
    format!("{prefix}_{:012x}{:016x}", now(), rand::random::<u64>())
}

pub fn write_private(path: &Path, data: &impl serde::Serialize) -> std::io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    // Large sessions can contain images and tool results. Stream the encoding
    // instead of allocating another copy of the complete transcript in memory.
    let temp = path.with_extension(id("tmp"));
    let handle = opts.open(&temp)?;
    let write = || -> std::io::Result<()> {
        let mut writer = BufWriter::new(handle);
        serde_json::to_writer(&mut writer, data)?;
        writer.flush()?;
        writer.get_ref().sync_all()
    };
    let result = write().and_then(|()| opencode_util::busy::rename_synced(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn reply(status: u16, body: Value) -> Reply {
    let bytes = if status == 204 { Vec::new() } else { serde_json::to_vec(&body).expect("JSON") };
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .header("cache-control", "no-store")
        .body(Full::new(Bytes::from(bytes)).boxed_unsync())
        .unwrap()
}

impl App {
    pub fn emit(&self, event: Value) {
        let _ = self.events.send(Bytes::from(format!("data: {event}\n\n")));
    }
    pub fn changed(&self, kind: &str, location: &Value, data: Value) {
        self.emit(json!({"id":id("evt"),"type":kind,"created":now(),"location":location,"data":data}));
    }
    fn subscribe(&self) -> Reply {
        let rx = self.events.subscribe();
        let hello = json!({"id":id("evt"),"type":"server.connected","data":{"stream":id("stream")}});
        let frames = futures_util::stream::unfold((rx, Some(hello)), |(mut rx, hello)| async move {
            let bytes = match hello {
                Some(hello) => Bytes::from(format!("data: {hello}\n\n")),
                None => match tokio::time::timeout(Duration::from_secs(8), rx.recv()).await {
                    Err(_) => Bytes::from_static(b": heartbeat\n\n"),
                    Ok(Ok(frame)) => frame,
                    Ok(Err(_)) => return None,
                },
            };
            Some((Ok::<_, Infallible>(Frame::data(bytes)), (rx, None)))
        });
        Response::builder()
            .header("content-type", "text/event-stream")
            .header("cache-control", "no-store")
            .body(StreamBody::new(frames).boxed_unsync())
            .unwrap()
    }

    async fn request(self: Arc<Self>, req: Request<Incoming>) -> Reply {
        if req.headers().contains_key("origin") {
            return reply(401, json!({"message":"Browser origins are not accepted"}));
        }
        #[cfg(unix)]
        if req.method() == "GET"
            && req.uri().path().starts_with("/api/experimental/persistent-pty/")
            && req.uri().path().ends_with("/connect")
        {
            return crate::terminal::connect(req);
        }
        if let Some(response) = self.pairing.handle(&req, &self.url, &self.auth, || self.sessions.active_count()) {
            return response;
        }
        if req.headers().get("authorization").map(|v| v.as_bytes()) != Some(self.auth.as_bytes()) {
            if !self.pairing.authorized(&req, &self.url) {
                return reply(401, json!({"message":"Authentication required"}));
            }
            if !crate::pair::permits(&req) {
                return reply(403, json!({"message":"Paired clients can only monitor or interrupt sessions."}));
            }
        }
        let (parts, body) = req.into_parts();
        let path = parts.uri.path();
        let method = parts.method.as_str();
        if method == "GET" && path == "/api/event" {
            return self.subscribe();
        }
        let query = url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect::<Query>();
        if method == "GET"
            && let Some(encoded) = path.strip_prefix("/api/fs/read/")
        {
            let Some(bytes) = crate::vcs::preview(&self.cwd, &query, encoded).await else {
                return reply(404, json!({"message":"Image preview unavailable."}));
            };
            return Response::builder()
                .header("content-type", "application/octet-stream")
                .header("cache-control", "no-store")
                .header("x-content-type-options", "nosniff")
                .body(Full::new(Bytes::from(bytes)).boxed_unsync())
                .unwrap();
        }
        let Ok(Ok(raw)) =
            tokio::time::timeout(Duration::from_secs(15), Limited::new(body, 4 * 1024 * 1024).collect()).await
        else {
            return reply(413, json!({"message":"Request too large or timed out"}));
        };
        let raw = raw.to_bytes();
        let body = if raw.is_empty() {
            json!({})
        } else if let Ok(v) = serde_json::from_slice(&raw) {
            v
        } else {
            return reply(400, json!({"message":"Expected JSON"}));
        };
        if body.get("_automation").is_some() {
            return reply(400, json!({"message":"Reserved internal request field"}));
        }
        if std::env::var_os("AGENTXCODE_TRACE_ROUTES").is_some() {
            eprintln!("{method} {path}")
        }
        match routes::dispatch(&self, method, path, &query, body).await {
            Ok(v) => reply(if v.is_null() { 204 } else { 200 }, v),
            Err(e) if method == "DELETE" && path == "/api/worktree" && e == crate::worktree::DIRTY => {
                reply(400, json!({"name":"WorktreeError","message":e,"data":{"message":e,"forceRequired":true}}))
            }
            Err(e) => reply(
                if e.starts_with("Unknown ") {
                    404
                } else if e == "Session already exists" {
                    409
                } else {
                    400
                },
                json!({"name":"BadRequest","message":e,"data":{"message":e}}),
            ),
        }
    }
}

pub async fn serve() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.iter().any(|a| a == "--version" || a == "-v") {
        println!("agentxcode v{VERSION}");
        return Ok(());
    }
    if args.first().map(String::as_str) != Some("serve") {
        return Err("Use agentxcode serve, or start the terminal with agentxcode".into());
    }
    let paths = Paths::from_env()?;
    let managed = args.iter().any(|a| a == "--service");
    let lease = args.iter().any(|a| a == "--stdio");
    let channel = Channels::from_env().channel;
    let file = Files::new(&paths, &channel).file;
    let mut guard = None;
    if managed {
        fs::create_dir_all(&paths.state)?;
        let lock =
            fs::OpenOptions::new().create(true).truncate(false).write(true).open(file.with_extension("rust.lock"))?;
        match lock.try_lock() {
            Ok(()) => guard = Some(lock),
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
    }
    let port = args.windows(2).find(|w| w[0] == "--port").map(|w| w[1].parse::<u16>()).transpose()?.unwrap_or(0);
    let password = if managed {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
    } else {
        std::env::var("OPENCODE_PASSWORD")
            .or_else(|_| std::env::var("OPENCODE_SERVER_PASSWORD"))
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or("Set OPENCODE_PASSWORD before starting a server manually")?
    };
    let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("opencode:{password}")));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let url = format!("http://{}", listener.local_addr()?);
    let dir = paths.data.join("rust-sessions");
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let app = Arc::new(App {
        sessions: Sessions::new(dir),
        signin: Default::default(),
        pairing: Default::default(),
        paths,
        cwd: std::env::current_dir()?,
        url: url.clone(),
        auth,
        events: broadcast::channel(256).0,
    });
    crate::automation::start(&app);
    let registration = id("srv");
    let shutdown = CancellationToken::new();
    if managed {
        write_private(
            &file,
            &json!({"id":registration,"version":VERSION,"pid":std::process::id(),"url":url,"password":password}),
        )?;
        let watch = file.clone();
        let key = registration.clone();
        let quit = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if opencode_local::registration::read(&watch).and_then(|v| v.id).as_deref() != Some(&key) {
                    quit.cancel();
                    break;
                }
            }
        });
    } else if lease {
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let mut buf = [0; 64];
            while let Ok(1..) = std::io::stdin().read(&mut buf) {}
            let _ = tx.send(());
        });
        let quit = shutdown.clone();
        tokio::spawn(async move {
            let _ = rx.await;
            quit.cancel();
        });
        println!("{}", json!({"url":url}));
    } else {
        println!("AgentXCode listening on {url}")
    }
    let limit = Arc::new(Semaphore::new(80));
    loop {
        let (stream, _) = tokio::select! {
            _=shutdown.cancelled()=>break,
            r=listener.accept()=>r?,
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
        let app = app.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |req| {
                        let app = app.clone();
                        async move { Ok::<_, Infallible>(app.request(req).await) }
                    }),
                )
                .with_upgrades()
                .await;
        });
    }
    if managed && opencode_local::registration::read(&file).and_then(|v| v.id) == Some(registration) {
        let _ = fs::remove_file(file);
    }
    drop(guard);
    Ok(())
}
