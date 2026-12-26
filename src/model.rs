//! Synchronous entry points for a worker thread. Dropping the async request
//! cancels it even while the local server is loading a model or between tokens.
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, Url, redirect::Policy};
use serde_json::{Value, json};
use std::{
    env,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const DEFAULT: &str = "http://127.0.0.1:11434/v1";
const INVALID_BASE: &str =
    "Set AGENTXCODE_BASE_URL to a loopback HTTP base such as http://127.0.0.1:11434/v1";
const MAX_ANSWER: usize = 256 * 1024;
const MAX_DOCUMENT: usize = 2 * 1024 * 1024;
const MAX_STREAM: usize = 32 * 1024 * 1024;

fn normalize(base: &str) -> Result<String> {
    // Validate the original authority too. A URL parser can normalize odd
    // spellings such as integer IPs, empty credentials and extra slashes.
    let authority = base
        .strip_prefix("http://")
        .context(INVALID_BASE)?
        .split('/')
        .next()
        .unwrap_or_default();
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !authority.ends_with(']') => {
            ensure!(
                port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().unwrap_or(0) > 0,
                INVALID_BASE
            );
            host
        }
        _ => authority,
    };
    ensure!(
        matches!(host, "127.0.0.1" | "[::1]" | "localhost")
            && !base.contains(['\\', '?', '#'])
            && !base.chars().any(|c| c.is_control() || c.is_whitespace()),
        INVALID_BASE
    );
    let mut url = Url::parse(base).context(INVALID_BASE)?;
    if host == "localhost" {
        // Always connect to a literal address, independent of DNS or hosts files.
        url.set_host(Some("127.0.0.1")).context(INVALID_BASE)?;
    }
    ensure!(
        matches!(url.host_str(), Some("127.0.0.1" | "[::1]")),
        INVALID_BASE
    );
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub fn endpoint() -> Result<String> {
    match env::var("AGENTXCODE_BASE_URL") {
        Ok(base) => normalize(&base),
        Err(env::VarError::NotPresent) => Ok(DEFAULT.to_owned()),
        Err(_) => bail!(INVALID_BASE),
    }
}

pub fn models(cancel: &AtomicBool) -> Result<Vec<String>> {
    let server = Server::configured()?;
    cancellable(cancel, server.models())
}

pub fn chat(
    model: &str,
    messages: &[Value],
    out: impl FnMut(&str),
    cancel: &AtomicBool,
) -> Result<String> {
    let server = Server::configured()?;
    cancellable(cancel, server.chat(model, messages, out))
}

fn cancellable<T>(cancel: &AtomicBool, request: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::select! {
                biased;
                _ = async {
                    while !cancel.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                } => bail!("Cancelled"),
                result = request => {
                    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
                    result
                }
            }
        })
}

struct Server {
    base: String,
    key: Option<String>,
}

impl Server {
    fn configured() -> Result<Self> {
        Ok(Self {
            base: endpoint()?,
            key: env::var("AGENTXCODE_API_KEY")
                .ok()
                .filter(|s| !s.is_empty()),
        })
    }

    async fn request(&self, path: &str, body: Option<Value>) -> Result<Response> {
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(if body.is_some() { 300 } else { 15 }))
            .build()?;
        let url = format!("{}/{path}", self.base);
        let mut request = match body {
            Some(body) => client.post(url).json(&body),
            None => client.get(url),
        };
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.map_err(|err| err.without_url())
            .context("Local model request failed. Check that the server is running and AGENTXCODE_BASE_URL is correct")?;
        let status = response.status();
        ensure!(
            status.is_success(),
            "Local model server returned HTTP {status}"
        );
        Ok(response)
    }

    async fn models(&self) -> Result<Vec<String>> {
        let mut response = self.request("models", None).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= MAX_DOCUMENT,
                "Model list too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).context("Invalid model list")?;
        let data = value["data"].as_array().context("Invalid model list")?;
        let mut ids: Vec<_> = data
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
            .map(str::to_owned)
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    async fn chat(
        &self,
        model: &str,
        messages: &[Value],
        mut out: impl FnMut(&str),
    ) -> Result<String> {
        let body = json!({"model":model, "messages":messages, "stream":true});
        let mut response = self.request("chat/completions", Some(body)).await?;
        let mut answer = String::new();
        let mut total = 0;
        let mut document = None;
        let mut pending = Vec::new();
        let mut event = Event::default();
        let mut previous_cr = false;
        while let Some(chunk) = response.chunk().await? {
            total += chunk.len();
            ensure!(total <= MAX_STREAM, "Model stream too large");
            // Some local servers ignore stream=true or omit the content type.
            if document.is_none() {
                document = chunk
                    .iter()
                    .find(|b| !b.is_ascii_whitespace())
                    .map(|b| *b == b'{');
            }
            match document {
                None => continue,
                Some(true) => {
                    ensure!(total <= MAX_DOCUMENT, "Model response too large");
                    pending.extend_from_slice(&chunk);
                }
                Some(false) => {
                    for part in chunk.split_inclusive(|b| matches!(b, b'\r' | b'\n')) {
                        let skip = previous_cr && part == b"\n";
                        previous_cr = part.ends_with(b"\r");
                        if skip {
                            continue;
                        }
                        ensure!(
                            pending.len() + part.len() <= MAX_DOCUMENT,
                            "Model stream line too long"
                        );
                        pending.extend_from_slice(part);
                        if previous_cr || part.ends_with(b"\n") {
                            if event.line(&pending, &mut answer, &mut out)? {
                                return Ok(answer);
                            }
                            pending.clear();
                        }
                    }
                }
            }
        }
        if document == Some(true) {
            let value = serde_json::from_slice(&pending).context("Invalid model response")?;
            append(&value, false, &mut answer, &mut out)?;
            return Ok(answer);
        }
        if !pending.is_empty() && event.line(&pending, &mut answer, &mut out)? {
            return Ok(answer);
        }
        bail!("Model stream ended before a complete answer")
    }
}

// Decode whole SSE fields, including UTF-8 characters split across TCP reads.
// A completion marker is required before a streamed edit can reach review.
#[derive(Default)]
struct Event {
    data: Vec<u8>,
    fields: usize,
}

impl Event {
    fn line(
        &mut self,
        line: &[u8],
        answer: &mut String,
        out: &mut impl FnMut(&str),
    ) -> Result<bool> {
        let line = line
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(line)
            .trim_ascii_end();
        let Some(data) = line.strip_prefix(b"data:") else {
            ensure!(
                !line.is_empty() || self.data.is_empty(),
                "Incomplete model event"
            );
            return Ok(false);
        };
        self.fields += 1;
        ensure!(
            self.fields <= 128 && self.data.len() + data.len() <= MAX_DOCUMENT,
            "Model event too large"
        );
        self.data.extend_from_slice(data);
        if self.data.trim_ascii() == b"[DONE]" {
            ensure!(!answer.is_empty(), "Empty model answer");
            return Ok(true);
        }
        let value: Value = match serde_json::from_slice(&self.data) {
            Ok(value) => value,
            Err(err) if err.is_eof() => {
                self.data.push(b'\n');
                return Ok(false);
            }
            Err(_) => bail!("Invalid model stream"),
        };
        self.data.clear();
        self.fields = 0;
        append(&value, true, answer, out)
    }
}

fn append(
    value: &Value,
    streaming: bool,
    answer: &mut String,
    out: &mut impl FnMut(&str),
) -> Result<bool> {
    ensure!(
        value["error"].is_null(),
        "Local model server reported an error"
    );
    let choices = value["choices"]
        .as_array()
        .context("Invalid model response")?;
    if choices.is_empty() && streaming && !value["usage"].is_null() {
        return Ok(false);
    }
    let choice = choices.first().context("Missing model answer")?;
    let reason = &choice["finish_reason"];
    ensure!(
        reason.is_null() || reason == "stop",
        "Incomplete model answer"
    );
    let field = if streaming { "delta" } else { "message" };
    ensure!(
        choice[field].is_object() || (streaming && choice[field].is_null() && reason == "stop"),
        "Invalid model response"
    );
    let content = &choice[field]["content"];
    if let Some(text) = content.as_str() {
        ensure!(
            answer.len() + text.len() <= MAX_ANSWER,
            "Model answer exceeds 256 KiB"
        );
        answer.push_str(text);
        if !text.is_empty() {
            out(text);
        }
    } else {
        ensure!(content.is_null(), "Expected a text response");
    }
    let complete = !streaming || reason == "stop";
    ensure!(!complete || !answer.is_empty(), "Empty model answer");
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        sync::Arc,
        thread::{self, JoinHandle},
    };

    #[test]
    fn only_literal_loopback_or_pinned_localhost() {
        assert_eq!(normalize("http://localhost:11434/v1/").unwrap(), DEFAULT);
        assert_eq!(
            normalize("http://[::1]:1234/").unwrap(),
            "http://[::1]:1234"
        );
        assert_eq!(
            normalize("http://127.0.0.1/v1").unwrap(),
            "http://127.0.0.1/v1"
        );
        for base in [
            "file:///tmp/socket",
            "https://127.0.0.1",
            "http://example.com",
            "http://localhost.evil",
            "http://127.0.0.1@evil",
            "http://user:secret@localhost",
            "http://@localhost",
            "http://[::1]@example.com",
            "http://127.0.0.1:65536",
            "http://localhost:/v1",
            "http://localhost/v1?key=secret",
            "http://localhost/v1#fragment",
            "http://0.0.0.0",
            "http://[::]",
            "http://127.1",
            "http://2130706433",
            "http://localhost\nevil",
        ] {
            assert!(normalize(base).is_err(), "{base}");
        }
    }

    // Use ephemeral test servers instead of mutating process-wide environment
    // variables. Read the entire request before closing even on Windows.
    fn mock(
        serve: impl FnOnce(&mut TcpStream, String, Vec<u8>) + Send + 'static,
    ) -> (Server, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut headers).unwrap() > 0);
            }
            let len = headers
                .to_lowercase()
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
                .map_or(0, |s| s.parse().unwrap());
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            serve(&mut socket, headers, body);
        });
        (
            Server {
                base,
                key: Some("test-key".into()),
            },
            handle,
        )
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
    const TOKEN: &str = r#"data: {"choices":[{"delta":{"content":"hello"}}]}"#;

    fn reply(body: &str, out: impl FnMut(&str)) -> Result<String> {
        let body = body.to_owned();
        let (server, handle) = mock(move |socket, headers, request| {
            assert!(headers.starts_with("POST /v1/chat/completions "));
            let payload: Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(payload["stream"], true);
            assert_eq!(payload["model"], "test");
            write!(socket, "{OK}{body}").unwrap();
        });
        let result = cancellable(&AtomicBool::new(false), server.chat("test", &[], out));
        handle.join().unwrap();
        result
    }

    #[test]
    fn list_models_uses_local_key_and_deduplicates() {
        let (server, handle) = mock(|socket, headers, _| {
            assert!(headers.starts_with("GET /v1/models "));
            assert!(
                headers
                    .to_lowercase()
                    .contains("authorization: bearer test-key")
            );
            let data = r#"{"data":[{"id":"b"},{"id":"a"},{"id":"b"},{"id":"bad\nvalue"}]}"#;
            write!(socket, "{OK}{data}").unwrap();
        });
        let ids = cancellable(&AtomicBool::new(false), server.models()).unwrap();
        handle.join().unwrap();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn server_sent_events_support_comments_multiline_and_crlf() {
        let mut tokens = Vec::new();
        let last = r#"data: {"choices":[{"delta":{"content":" 🌙"}}]}"#;
        let body = format!(": keepalive\r\n\r\n{TOKEN}\r\n\r\n{last}\r\n\r\ndata: [DONE]");
        let answer = reply(&body, |s| tokens.push(s.to_owned())).unwrap();
        assert_eq!(tokens, ["hello", " 🌙"]);
        assert_eq!(answer, "hello 🌙");
        let stop = "data: {\"choices\": [\ndata: {\"finish_reason\": \"stop\"}]}\n\n";
        assert_eq!(reply(&format!("{TOKEN}\n{stop}"), |_| {}).unwrap(), "hello");
        assert_eq!(
            reply(&format!("\u{feff}{TOKEN}\r\rdata: [DONE]\r\r"), |_| {}).unwrap(),
            "hello"
        );
    }

    #[test]
    fn non_streaming_fallback_and_length_limits() {
        let body = r#" {"choices":[{"message":{"content":"hello"},"finish_reason":"stop"}]}"#;
        let mut visible = String::new();
        assert_eq!(reply(body, |s| visible.push_str(s)).unwrap(), "hello");
        assert_eq!(visible, "hello");
        let huge = body.replace("hello", &"x".repeat(MAX_ANSWER + 1));
        assert!(reply(&huge, |_| panic!("overflow emitted")).is_err());
    }

    #[test]
    fn malformed_truncated_or_incomplete_answers_are_rejected() {
        for body in [
            TOKEN,
            "data: [DONE]\n\n",
            "data: nope\n\n",
            "data: {\n\n",
            &format!("{TOKEN}\n\ndata: {{\"choices\":[null]}}\n\ndata: [DONE]\n\n"),
            r#"data: {"error":{"message":"failure"}}"#,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"length"}]}"#,
        ] {
            assert!(reply(body, |_| {}).is_err(), "{body}");
        }
    }

    #[test]
    fn redirect_is_never_followed() {
        let (server, handle) = mock(|socket, _, _| {
            write!(
                socket,
                "HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n"
            )
            .unwrap();
        });
        let err = cancellable(&AtomicBool::new(false), server.models()).unwrap_err();
        handle.join().unwrap();
        assert!(err.to_string().contains("302"));
    }

    #[test]
    fn cancellation_interrupts_a_stalled_request() {
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let (server, handle) = mock(move |socket, _, _| {
            write!(socket, "{OK}").unwrap();
            signal.store(true, Ordering::Relaxed);
            // Keep the body open until the client disconnects or the read times out.
            let _ = socket.read(&mut [0]);
        });
        let err = cancellable(&cancel, server.chat("test", &[], |_| {})).unwrap_err();
        handle.join().unwrap();
        assert_eq!(err.to_string(), "Cancelled");
    }
}
