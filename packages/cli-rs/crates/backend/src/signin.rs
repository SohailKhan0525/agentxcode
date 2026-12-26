//! One short-lived browser sign-in per local server. The public callback
//! listener never accepts API commands and never returns provider error text.
use crate::chatgpt;
use crate::service::{App, Query, Result, id, now};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, oneshot, watch};
use tokio::time::timeout;

const LIFETIME: Duration = Duration::from_secs(300);
const LIMIT: usize = 24 * 1024;
const INVALID: &str = "Invalid sign-in link. Use the complete redirect URL from this sign-in attempt.";
const FAILED: &str = "Could not finish ChatGPT sign-in. Please start again.";
const DENIED: &str = "ChatGPT sign-in was declined.";

#[derive(Default)]
pub struct Attempts(Mutex<Option<Current>>);

struct Current {
    id: String,
    time: Value,
    redirect: String,
    state: String,
    status: watch::Receiver<Status>,
    paste: Option<oneshot::Sender<Query>>,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Clone, Copy)]
enum Status {
    Pending,
    Refreshing,
    Complete,
    Expired,
    Failed(&'static str),
}

impl Status {
    fn active(self) -> bool {
        matches!(self, Self::Pending | Self::Refreshing)
    }

    fn value(self, time: &Value) -> Value {
        match self {
            Self::Pending | Self::Refreshing => json!({"status":"pending","time":time}),
            Self::Complete => json!({"status":"complete","time":time}),
            Self::Expired => json!({"status":"expired","time":time}),
            Self::Failed(message) => json!({"status":"failed","message":message,"time":time}),
        }
    }
}

pub async fn route(app: &Arc<App>, method: &str, rest: &[&str], body: &Value, location: &Value) -> Result<Value> {
    let mut slot = app.signin.0.lock().await;
    let located = |data: Value| Ok(json!({"location":location,"data":data}));
    if method == "POST" && rest.is_empty() {
        let begin = match body["methodID"].as_str() {
            Some("chatgpt") => chatgpt::begin,
            Some("chatgpt-new") => chatgpt::begin_new,
            _ => return Err("Unknown ChatGPT sign-in method".into()),
        };
        if slot.as_ref().is_some_and(|current| current.status.borrow().active()) {
            return Err("A ChatGPT sign-in is already open. Finish or cancel it before starting another.".into());
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|_| "Cannot open the local sign-in listener")?;
        let host = listener.local_addr().map_err(|_| "Cannot read the local sign-in address")?.to_string();
        let redirect = format!("http://{host}/auth/callback");
        let attempt = begin(&app.paths.data, &redirect)?;
        let created = now();
        let time = json!({"created":created,"expires":created + LIFETIME.as_millis() as u64});
        let key = id("att");
        let data = json!({"attemptID":key,"url":attempt.url,"mode":"auto","paste":true,"time":time,
            "instructions":"Sign in with ChatGPT to connect AGENTX CODE."});
        let (paste, pasted) = oneshot::channel();
        let (cancel, cancelled) = oneshot::channel();
        let (update, status) = watch::channel(Status::Pending);
        *slot = Some(Current {
            id: key,
            time,
            redirect,
            state: attempt.state.clone(),
            status,
            paste: Some(paste),
            cancel: Some(cancel),
        });
        let app = Arc::clone(app);
        let location = location.clone();
        tokio::spawn(async move {
            let sign_in = async {
                let (query, stream) = tokio::select! {
                    result = listen(listener, &host, &attempt.state) => result?,
                    result = pasted => (result.ok()?, None),
                };
                let outcome = if query.contains_key("error") {
                    Status::Failed(DENIED)
                } else if chatgpt::complete(&app.paths.data, attempt, &query).await.is_err() {
                    Status::Failed(FAILED)
                } else {
                    Status::Refreshing
                };
                Some((outcome, stream))
            };
            let (outcome, stream) = tokio::select! {
                biased;
                _ = cancelled => return,
                result = timeout(LIFETIME, sign_in) => match result {
                    Ok(Some(result)) => result,
                    Ok(None) => (Status::Failed(FAILED), None),
                    Err(_) => (Status::Expired, None),
                }
            };
            update.send_replace(outcome);
            let saved = matches!(outcome, Status::Refreshing);
            if let Some(socket) = stream {
                page(socket, saved).await;
            }
            if saved {
                // Credentials have been saved. A temporary catalog outage must
                // not turn that success into a request to sign in again.
                let _ = timeout(Duration::from_secs(12), crate::plan::refresh(&app.paths.data)).await;
                for event in ["integration.updated", "provider.updated", "model.updated"] {
                    app.changed(event, &location, json!({}));
                }
                update.send_replace(Status::Complete);
            }
        });
        return located(data);
    }

    let current = slot
        .as_mut()
        .filter(|entry| rest.first() == Some(&entry.id.as_str()))
        .ok_or("Unknown ChatGPT sign-in attempt")?;
    let status = *current.status.borrow();
    match (method, rest) {
        ("GET", [_]) => located(status.value(&current.time)),
        ("DELETE", [_]) => {
            if matches!(status, Status::Pending)
                && let Some(cancel) = current.cancel.take()
            {
                let _ = cancel.send(());
                *slot = None;
            }
            Ok(Value::Null)
        }
        ("POST", [_, "complete"]) if matches!(status, Status::Pending) => {
            let text = body["code"].as_str().ok_or(INVALID)?.trim();
            let query = callback(text, &current.redirect, &current.state).ok_or(INVALID)?;
            current.paste.take().ok_or(INVALID)?.send(query).map_err(|_| INVALID)?;
            Ok(Value::Null)
        }
        _ => Err("No pending ChatGPT sign-in for this request".into()),
    }
}

// Match the exact loopback destination before parsing any parameters. Pasted
// URLs and browser callbacks follow the same state and duplicate checks.
fn callback(text: &str, destination: &str, state: &str) -> Option<Query> {
    if text.len() > LIMIT || text.contains('#') || state.is_empty() {
        return None;
    }
    let raw = text.strip_prefix(destination)?.strip_prefix('?')?;
    let mut query = Query::new();
    for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        if key.is_empty()
            || value.chars().any(char::is_control)
            || query.insert(key.into_owned(), value.into_owned()).is_some()
        {
            return None;
        }
    }
    if query.get("state")? != state
        || query.contains_key("code") == query.contains_key("error")
        || query.get("code").or_else(|| query.get("error"))?.is_empty()
    {
        return None;
    }
    Some(query)
}

fn request(headers: &str, host: &str, state: &str) -> Option<Query> {
    let mut lines = headers.split("\r\n");
    let target = lines.next()?.strip_prefix("GET ")?.strip_suffix(" HTTP/1.1")?;
    if target.chars().any(char::is_whitespace) {
        return None;
    }
    let mut seen = false;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.trim() != name
            || name.eq_ignore_ascii_case("transfer-encoding")
            || (name.eq_ignore_ascii_case("content-length") && value.trim() != "0")
        {
            return None;
        }
        if name.eq_ignore_ascii_case("host") {
            if seen || value.trim() != host {
                return None;
            }
            seen = true;
        }
    }
    seen.then_some(())?;
    callback(target, "/auth/callback", state)
}

async fn read(socket: &mut TcpStream, host: &str, state: &str) -> Option<Query> {
    let mut bytes = Vec::with_capacity(2048);
    let mut part = [0; 2048];
    loop {
        let n = socket.read(&mut part).await.ok()?;
        if n == 0 || bytes.len() + n > LIMIT {
            return None;
        }
        bytes.extend_from_slice(&part[..n]);
        if let Some(headers) = bytes.strip_suffix(b"\r\n\r\n") {
            return request(std::str::from_utf8(headers).ok()?, host, state);
        }
    }
}

async fn listen(listener: TcpListener, host: &str, state: &str) -> Option<(Query, Option<TcpStream>)> {
    loop {
        let (mut socket, _) = listener.accept().await.ok()?;
        if let Ok(Some(query)) = timeout(Duration::from_secs(2), read(&mut socket, host, state)).await {
            return Some((query, Some(socket)));
        }
        // A favicon, preconnect, stale tab or bad state must not consume the attempt.
        page(socket, false).await;
    }
}

async fn page(mut socket: TcpStream, success: bool) {
    let (status, message) = if success {
        (
            "200 OK",
            "ChatGPT is connected. Eligible requests with a ChatGPT plan model use your plan or credits. You can close this tab and return to your terminal.",
        )
    } else {
        ("400 Bad Request", "Sign-in did not finish. Return to your terminal and try again.")
    };
    let usage =
        if success { r#"<a href="https://chatgpt.com/settings/usage" rel="noreferrer">Manage usage</a>"# } else { "" };
    let body = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>AGENTX CODE</title><style>
body{{background:#151413;color:#e8e5dd;font:17px/1.55 system-ui;margin:0;min-height:92vh;display:grid;place-items:center}}
main{{max-width:30rem;margin:1.5rem}}h1{{color:#78d7c4;font:bold 1.5rem monospace;letter-spacing:.09em}}a{{color:#78d7c4}}
</style><main><h1>AGENTX CODE</h1><p>{message}</p>{usage}</main></html>"#
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'\r\n\r\n{body}",
        body.len()
    );
    let _ = timeout(Duration::from_secs(1), socket.write_all(response.as_bytes())).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_redirect_and_do_not_collapse_duplicate_parameters() {
        let base = "http://127.0.0.1:1234/auth/callback";
        let parse = |query: &str| callback(&format!("{base}?{query}"), base, "abc");
        assert_eq!(parse("code=a%2Bb&state=abc").unwrap()["code"], "a+b");
        assert!(parse("error=access_denied&state=abc").is_some());
        for bad in [
            "code=a",
            "code=&state=abc",
            "state=abc",
            "code=a&state=wrong",
            "code=a&state=abc&%73tate=abc",
            "state=abc&code=a&code=b",
            "code=a&state=abc&client_id=A&client_id=B",
            "code=a&state=abc&error=denied",
            "code=a&state=abc#x",
            "code=%00&state=abc",
        ] {
            assert!(parse(bad).is_none());
        }
        assert!(callback("http://localhost:1234/auth/callback?code=x&state=abc", base, "abc").is_none());
        assert!(callback(&format!("{base}/more?code=x&state=abc"), base, "abc").is_none());
    }

    #[test]
    fn callback_requires_one_matching_host_and_exact_method() {
        let valid = "GET /auth/callback?code=x&state=abc HTTP/1.1\r\nHost: 127.0.0.1:4567";
        let parse = |headers: &str| request(headers, "127.0.0.1:4567", "abc");
        assert!(parse(valid).is_some());
        assert!(parse(&valid.replace("4567", "4568")).is_none());
        assert!(parse(&valid.replace("GET", "POST")).is_none());
        assert!(parse(&format!("{valid}\r\nhOSt: 127.0.0.1:4567")).is_none());
        assert!(parse(&format!("{valid}\r\nTransfer-Encoding: chunked")).is_none());
    }

    #[tokio::test]
    async fn invalid_browser_requests_do_not_consume_the_attempt() {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (query, stream) = listen(socket, &addr.to_string(), "correct").await.unwrap();
            assert_eq!(query["code"], "private");
            page(stream.unwrap(), true).await;
        });
        for (state, expected) in [("wrong", "400 Bad Request"), ("correct", "200 OK")] {
            let mut browser = TcpStream::connect(addr).await.unwrap();
            let request = format!("GET /auth/callback?code=private&state={state} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
            browser.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            timeout(Duration::from_secs(3), browser.read_to_string(&mut response)).await.unwrap().unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {expected}")));
            assert!(response.contains("AGENTX CODE"));
            assert!(response.contains("Cache-Control: no-store"));
            assert!(!response.contains("private"));
        }
        server.await.unwrap();
    }
}
