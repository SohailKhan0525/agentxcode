//! Synchronous entry points for a worker thread. Dropping the async request
//! cancels it even while the local server is loading a model or between tokens.
use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, Response, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const DEFAULT: &str = "http://127.0.0.1:11434/v1";
const LOCAL_BASES: [&str; 3] = [
    DEFAULT,
    "http://127.0.0.1:1234/v1",
    "http://127.0.0.1:8080/v1",
];
// Bound the entire response, including a server that never finishes its body.
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const INVALID_BASE: &str =
    "Set AGENTXCODE_BASE_URL to a loopback HTTP base such as http://127.0.0.1:11434/v1";
const MAX_ANSWER: usize = 256 * 1024;
const MAX_DOCUMENT: usize = 2 * 1024 * 1024;
const MAX_STREAM: usize = 32 * 1024 * 1024;

pub fn normalize(base: &str) -> Result<String> {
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
            && !crate::providers::looks_like_key(base)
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

fn configured_base() -> Result<Option<String>> {
    match env::var("AGENTXCODE_BASE_URL") {
        Ok(base) => Ok(Some(base)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => bail!(INVALID_BASE),
    }
}

pub fn endpoint() -> Result<String> {
    normalize(configured_base()?.as_deref().unwrap_or(DEFAULT))
}

/// A successful lookup returns its origin along with the list. The session pins
/// that origin for later requests. Only model names are queried during discovery.
pub fn models(base: Option<&str>, cancel: &AtomicBool) -> Result<(String, Vec<String>)> {
    let server = Server::configured(base)?;
    cancellable(cancel, discover(server, &LOCAL_BASES, PROBE_TIMEOUT))
}

pub fn chat(
    base: Option<&str>,
    model: &str,
    messages: &[Value],
    out: impl FnMut(&str),
    cancel: &AtomicBool,
) -> Result<String> {
    // Never retry a prompt against another process. An explicit model can
    // also be used with an endpoint that has no model-list API.
    let server = Server::configured(base)?.unwrap_or_else(|| Server::anonymous(DEFAULT));
    cancellable(cancel, server.chat(model, messages, out)).map_err(|error| server.explain(error))
}

/// No guessed port may receive credentials or an actual conversation.
async fn discover(
    pinned: Option<Server>,
    candidates: &[&str],
    timeout: Duration,
) -> Result<(String, Vec<String>)> {
    if let Some(server) = pinned {
        let ids = server
            .models()
            .await
            .map_err(|error| server.explain(error))?;
        return Ok((server.base, ids));
    }
    let mut diagnosis = None;
    for &base in candidates {
        let server = Server::anonymous(base);
        match tokio::time::timeout(timeout, server.models()).await {
            Ok(Ok(ids)) => return Ok((server.base, ids)),
            Ok(Err(error)) => {
                // Prefer an actionable server response over connection errors
                // from the other ports.
                if !error
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(reqwest::Error::is_connect)
                {
                    diagnosis.get_or_insert_with(|| server.explain(error));
                }
            }
            Err(_) => {
                diagnosis.get_or_insert_with(|| server.timeout());
            }
        }
    }
    Err(diagnosis.unwrap_or_else(|| anyhow!(
        "No local model server found on ports 11434, 1234 or 8080.\nStart one, load a model and retry /models.\nChoose a different server or provider with /connect."
    )))
}

/// Called only after the user has explicitly chosen this provider. This path
/// never reads local credentials or participates in loopback discovery.
pub fn remote(
    base: &str,
    key: &str,
    model: &str,
    messages: &[Value],
    out: impl FnMut(&str),
    cancel: &AtomicBool,
) -> Result<String> {
    let server = Server::provider(base, key)?;
    cancellable(cancel, server.chat(model, messages, out)).map_err(|e| server.explain(e))
}

pub fn remote_models(base: &str, key: &str, cancel: &AtomicBool) -> Result<Vec<String>> {
    let server = Server::provider(base, key)?;
    cancellable(cancel, server.models()).map_err(|e| server.explain(e))
}

pub(crate) fn cancellable<T>(
    cancel: &AtomicBool,
    request: impl Future<Output = Result<T>>,
) -> Result<T> {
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

// Serialize straight from the session. Building a JSON value here would clone
// the entire conversation before reqwest encodes it.
#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: &'a [Value],
    stream: bool,
}

struct Server {
    base: String,
    key: Option<String>,
}

impl Server {
    fn anonymous(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            key: None,
        }
    }

    fn provider(base: &str, key: &str) -> Result<Self> {
        let invalid = "Use a valid HTTPS provider base without credentials, query or fragment.";
        let rest = base.strip_prefix("https://").context(invalid)?;
        let authority = rest.split('/').next().unwrap_or_default();
        ensure!(
            !authority.is_empty()
                && !authority.contains(['@', '%'])
                && !authority.ends_with(':')
                && !base.contains(['?', '#', '\\'])
                && !base.chars().any(|c| c.is_whitespace() || c.is_control()),
            "{invalid}"
        );
        let url = Url::parse(base).map_err(|_| anyhow!(invalid))?;
        ensure!(
            url.scheme() == "https"
                && url.has_host()
                && url.port() != Some(0)
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "{invalid}"
        );
        if !key.is_empty() {
            crate::providers::validate_key(key)?;
        }
        Ok(Self {
            base: url.as_str().trim_end_matches('/').to_owned(),
            key: (!key.is_empty()).then(|| key.to_owned()),
        })
    }

    fn is_provider(&self) -> bool {
        self.base.starts_with("https://")
    }

    fn configured(selected: Option<&str>) -> Result<Option<Self>> {
        let key = match env::var("AGENTXCODE_API_KEY") {
            Ok(key) => Some(key).filter(|s| !s.is_empty()),
            Err(env::VarError::NotPresent) => None,
            Err(_) => bail!("Invalid AGENTXCODE_API_KEY"),
        };
        Self::select(selected, configured_base()?.as_deref(), key)
    }

    fn select(
        selected: Option<&str>,
        configured: Option<&str>,
        key: Option<String>,
    ) -> Result<Option<Self>> {
        if selected.is_none() && configured.is_none() && key.is_none() {
            return Ok(None);
        }
        let original = configured.unwrap_or(DEFAULT);
        let base = normalize(selected.unwrap_or(original))?;
        // /connect may opt into a different local server. The original
        // credential is scoped to the full configured base, including path.
        let key = key.filter(|_| normalize(original).is_ok_and(|url| url == base));
        if let Some(value) = &key {
            crate::providers::validate_key(value).context("Check AGENTXCODE_API_KEY")?;
        }
        Ok(Some(Self { base, key }))
    }

    fn timeout(&self) -> anyhow::Error {
        anyhow!(
            "Local server at {} timed out. Check the server and retry.\nChoose a different server or provider with /connect.",
            self.base
        )
    }

    // Neither the CLI nor the TUI should expose the HTTP library's error
    // chain, headers or response bodies when a local server is unavailable.
    fn explain(&self, error: anyhow::Error) -> anyhow::Error {
        let Some(cause) = error.downcast_ref::<reqwest::Error>() else {
            return error;
        };
        if self.is_provider() {
            return if cause.is_timeout() {
                anyhow!("The provider request timed out. Check your connection and retry.")
            } else if cause.is_connect() {
                anyhow!("Could not establish a secure connection to the provider.")
            } else {
                anyhow!("Provider request failed. Check the provider settings and retry.")
            };
        }
        if cause.is_timeout() {
            self.timeout()
        } else if cause.is_connect() {
            anyhow!(
                "Cannot reach {}. Start your local model server and retry /models.\nChoose a different server or provider with /connect.",
                self.base
            )
        } else if cause.is_builder() {
            anyhow!("Check AGENTXCODE_API_KEY and the local server URL.")
        } else {
            anyhow!(
                "Local server at {} interrupted the response. Check the server and retry.",
                self.base
            )
        }
    }

    async fn request(&self, path: &str, body: Option<ChatRequest<'_>>) -> Result<Response> {
        let client = Client::builder()
            .no_proxy()
            .https_only(self.is_provider())
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(if body.is_some() {
                300
            } else if self.is_provider() {
                15
            } else {
                5
            }))
            .build()?;
        let url = format!("{}/{path}", self.base);
        let mut request = match body {
            Some(body) => client.post(url).json(&body),
            None => client.get(url),
        };
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await?;
        let status = response.status();
        if self.is_provider() && !status.is_success() {
            let advice = match status.as_u16() {
                401 | 403 => "Check the provider API key and account access.",
                404 | 405 if path == "models" => {
                    "Model listing unavailable. Choose a model with /models."
                }
                404 | 405 => "Check the model and provider configuration.",
                429 => "Check the rate limit or quota and retry later.",
                _ => "Check the provider settings and retry.",
            };
            bail!("Provider returned HTTP {status}. {advice}");
        }
        match status.as_u16() {
            200..=299 => {}
            401 | 403 => bail!(
                "Local server at {} returned HTTP {status}. Check AGENTXCODE_API_KEY and AGENTXCODE_BASE_URL.",
                self.base
            ),
            404 | 405 if path == "models" => bail!(
                "No model list at {}/models (HTTP {status}). Check the API prefix in /connect or set AGENTXCODE_MODEL before launching.",
                self.base
            ),
            404 | 405 => bail!(
                "HTTP {status} at {}/{path}. Check the API prefix and choose a loaded model with /models.",
                self.base
            ),
            _ => bail!("Local server at {} returned HTTP {status}", self.base),
        }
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
        // Ignore large, provider-specific metadata objects instead of building
        // a second full JSON DOM just to look up names.
        #[derive(Deserialize)]
        struct Catalog {
            data: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: Option<String>,
        }
        let listing: Catalog = serde_json::from_slice(&bytes).map_err(|_| {
            if self.is_provider() {
                return anyhow!("Invalid provider model list. Select a model with /models.");
            }
            anyhow!(
                "No compatible model list at {}/models. Check the API prefix with /connect.",
                self.base
            )
        })?;
        let mut ids: Vec<_> = listing
            .data
            .into_iter()
            .filter_map(|entry| entry.id)
            .filter(|id| {
                !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
            })
            .collect();
        ensure!(
            !self.is_provider() || !ids.is_empty(),
            "No models available for this provider. Check your account access."
        );
        ensure!(
            !ids.is_empty(),
            "Connected to {} but no models are listed.\nLoad a chat model and retry /models. Use /connect to change providers.",
            self.base
        );
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    async fn chat(
        &self,
        model: &str,
        messages: &[Value],
        mut out: impl FnMut(&str),
    ) -> Result<String> {
        let body = ChatRequest {
            model,
            messages,
            stream: true,
        };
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
            let value =
                serde_json::from_slice(&pending).map_err(|_| anyhow!("Invalid model response"))?;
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
    ensure!(value["error"].is_null(), "Model server reported an error");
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
    fn provider_bases_are_https_only_and_never_echo_credentials() {
        for base in [
            "http://provider.invalid/v1",
            "http://127.0.0.1:1234/v1",
            "https://user:private@provider.invalid/v1",
            "https://@provider.invalid/v1",
            "https:///provider.invalid/v1",
            "https://provider.invalid:0/v1",
            "https://provider.invalid:/v1",
            "https://provider.invalid?key=private",
            "https://provider.invalid/path#private",
            "https://provider.invalid\\other.example/v1",
            "https://provider.invalid/\n",
        ] {
            let cancel = AtomicBool::new(false);
            let err = remote_models(base, "private", &cancel).unwrap_err();
            assert!(!format!("{err:#}").contains("private"));
            assert!(err.to_string().contains("HTTPS"));
        }
        let base = "https://provider.invalid/api/v1/";
        let provider = Server::provider(base, "").unwrap();
        assert!(provider.is_provider());
        assert!(provider.key.is_none());
        assert_eq!(provider.base, "https://provider.invalid/api/v1");
        let provider = Server::provider(base, "correct-key").unwrap();
        assert_eq!(provider.key.as_deref(), Some("correct-key"));
        assert!(Server::provider(base, "key\r\nCookie: nope").is_err());
        let cancel = AtomicBool::new(true);
        let err = remote(base, "private", "id", &[], |_| {}, &cancel).unwrap_err();
        assert_eq!(err.to_string(), "Cancelled");
    }

    #[test]
    fn explicit_base_or_key_pins_discovery_and_credentials() {
        assert!(Server::select(None, None, None).unwrap().is_none());
        let base = "http://127.0.0.1:1234/v1";
        let key = || Some("test-key".to_owned());
        let selected = Server::select(None, Some(base), None).unwrap().unwrap();
        assert_eq!(selected.base, base);
        let default = Server::select(None, None, key()).unwrap().unwrap();
        assert_eq!(default.base, DEFAULT);
        assert_eq!(default.key.as_deref(), Some("test-key"));
        let pinned = Server::select(Some(base), Some("http://localhost:1234/v1/"), key())
            .unwrap()
            .unwrap();
        assert_eq!(pinned.key.as_deref(), Some("test-key"));
        for changed in [
            DEFAULT,
            "http://127.0.0.1:1234/other",
            "http://[::1]:1234/v1",
        ] {
            let selected = Server::select(Some(changed), Some(base), key())
                .unwrap()
                .unwrap();
            assert!(selected.key.is_none());
        }
        assert!(Server::select(Some("http://example.com/v1"), Some(base), key()).is_err());
    }

    #[test]
    fn auto_discovery_skips_stalled_and_empty_servers_then_pins_a_working_base() {
        let (stalled, a) = mock(|socket, headers, _| {
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            write!(socket, "{OK}{{").unwrap();
            // The client must abandon a stalled body before trying the next server.
            let _ = socket.read(&mut [0]);
        });
        let (empty, b) = mock(|socket, _, _| {
            write!(socket, r#"{OK}{{"data":[]}}"#).unwrap();
        });
        let (working, c) = mock(|socket, headers, body| {
            assert!(headers.starts_with("GET /v1/models "));
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            assert!(body.is_empty());
            write!(socket, r#"{OK}{{"data":[{{"id":"local-chat"}}]}}"#).unwrap();
        });
        let candidates = [
            stalled.base.as_str(),
            empty.base.as_str(),
            working.base.as_str(),
        ];
        let (base, ids) = cancellable(
            &AtomicBool::new(false),
            discover(None, &candidates, PROBE_TIMEOUT),
        )
        .unwrap();
        assert_eq!(base, working.base);
        assert_eq!(ids, ["local-chat"]);
        for handle in [a, b, c] {
            handle.join().unwrap();
        }
    }

    #[test]
    fn pinned_lookup_diagnoses_failures_without_fallback_or_raw_responses() {
        let guard = TcpListener::bind("127.0.0.1:0").unwrap();
        guard.set_nonblocking(true).unwrap();
        let unused = format!("http://{}/v1", guard.local_addr().unwrap());
        for (reply, hint) in [
            (
                "HTTP/1.1 401 Unauthorized\r\n\r\nprivate",
                "AGENTXCODE_API_KEY",
            ),
            (
                "HTTP/1.1 403 Forbidden\r\n\r\nprivate",
                "AGENTXCODE_API_KEY",
            ),
            ("HTTP/1.1 404 Not Found\r\n\r\nprivate", "/connect"),
            ("HTTP/1.1 200 OK\r\n\r\nprivate", "/connect"),
            ("HTTP/1.1 200 OK\r\n\r\n{\"data\":[]}", "Load a chat model"),
        ] {
            let (server, handle) = mock(move |socket, _, _| {
                write!(socket, "{reply}").unwrap();
            });
            let err = cancellable(
                &AtomicBool::new(false),
                discover(Some(server), &[&unused], PROBE_TIMEOUT),
            )
            .unwrap_err();
            let message = format!("{err:#}");
            assert!(message.contains(hint), "{message}");
            assert!(!message.contains("private"));
            assert!(!message.contains("test-key"));
            handle.join().unwrap();
            assert_eq!(
                guard.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }

    #[test]
    fn no_server_gives_recovery_steps_instead_of_an_error_chain() {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", socket.local_addr().unwrap());
        drop(socket);
        let err = cancellable(
            &AtomicBool::new(false),
            discover(Some(Server::anonymous(&base)), &[], PROBE_TIMEOUT),
        )
        .unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains(&base) && message.contains("/connect") && message.contains("/models"),
            "{message}"
        );
        assert!(!message.contains("tcp connect") && !message.contains("os error"));
        assert_eq!(err.chain().count(), 1);
        let missing =
            cancellable(&AtomicBool::new(false), discover(None, &[], PROBE_TIMEOUT)).unwrap_err();
        assert!(missing.to_string().contains("11434, 1234 or 8080"));
    }

    #[test]
    fn discovery_cancels_while_waiting_for_body() {
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let (server, handle) = mock(move |socket, _, _| {
            write!(socket, "{OK}").unwrap();
            signal.store(true, Ordering::Relaxed);
            let _ = socket.read(&mut [0]);
        });
        let error =
            cancellable(&cancel, discover(None, &[&server.base], PROBE_TIMEOUT)).unwrap_err();
        handle.join().unwrap();
        assert_eq!(error.to_string(), "Cancelled");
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
