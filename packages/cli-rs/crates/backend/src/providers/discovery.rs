//! Query the API that will receive the prompt, with the same credentials.
//! Only IDs and supported effort flags are retained under a digest of the request
//! identity. No redirects, provider-supplied links, retries or fallback keys.
use super::{Account, Efforts, Endpoint, Model, Providers, Source, config, endpoint};
use futures_util::{StreamExt, stream};
use reqwest::{
    Client,
    header::{HeaderName, HeaderValue},
};
use ring::digest;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::time::timeout;
use url::Url;

const MAX_SOURCES: usize = 32;
const MAX_ENTRIES: usize = 64;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_MODELS: usize = 4096;
const TTL: Duration = Duration::from_secs(120);
const WAIT: Duration = Duration::from_secs(5);

type Scope = [u8; 32];
#[derive(Default)]
struct Slot {
    data: Mutex<Option<Set>>,
    refresh: tokio::sync::Mutex<()>,
}
static CACHE: LazyLock<Mutex<HashMap<Scope, Arc<Slot>>>> = LazyLock::new(Default::default);
static IN_FLIGHT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

#[derive(Copy, Clone, Eq, PartialEq)]
enum Api {
    OpenAI,
    Anthropic,
    Google,
    OpenRouter,
}

type Listing = HashMap<String, Option<Efforts>>;

struct Set {
    expires: Instant,
    models: Listing,
}

struct Probe {
    scope: Scope,
    url: Url,
    api: Api,
}

impl Probe {
    fn new(target: &Endpoint) -> Option<Self> {
        let mut url = endpoint(&target.base_url)?;
        let api = match target.protocol.as_str() {
            "messages" => Api::Anthropic,
            "generate-content" => Api::Google,
            _ if matches!(url.host_str(), Some("openrouter.ai" | "eu.openrouter.ai")) => Api::OpenRouter,
            _ => Api::OpenAI,
        };
        let base = url.path().trim_end_matches('/');
        let suffix = if api == Api::OpenRouter { "models/user" } else { "models" };
        url.set_path(&format!("{base}/{suffix}"));
        let mut digest = digest::Context::new(&digest::SHA256);
        digest.update(&[api as u8]);
        for value in std::iter::once(url.as_str())
            .chain(std::iter::once(target.api_key.as_deref().unwrap_or_default()))
            .chain(target.headers.iter().flat_map(|(name, value)| [name.as_str(), value.as_str()]))
        {
            digest.update(&(value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
        let scope = digest.finish().as_ref().try_into().ok()?;
        Some(Self { scope, url, api })
    }

    fn allows(&self, model: &str, row: &mut Model, configured: bool) -> bool {
        let Some(slot) = CACHE.lock().unwrap().get(&self.scope).cloned() else { return false };
        let set = slot.data.lock().unwrap();
        let Some(efforts) =
            set.as_ref().filter(|s| s.expires > Instant::now()).and_then(|s| s.models.get(normalize(self.api, model)))
        else {
            return false;
        };
        // A credential's own listing wins over a bundled capability table.
        // An explicit per-model configuration may narrow the list further.
        if let Some(levels) = efforts {
            if configured || row.budgeted {
                if let Some(options) = row.info["variants"].as_array_mut() {
                    options.retain(|v| v["id"].as_str().is_some_and(|id| levels.contains(id)));
                }
            } else {
                row.info["variants"] = levels.variants(&row.protocol);
            }
        }
        true
    }

    async fn refresh(self, target: Endpoint, client: &Client) {
        let slot = {
            let mut cache = CACHE.lock().unwrap();
            if cache.len() >= MAX_ENTRIES && !cache.contains_key(&self.scope) {
                let old = cache
                    .iter()
                    .filter(|(_, slot)| Arc::strong_count(slot) == 1)
                    .map(|(key, slot)| (*key, slot.data.lock().unwrap().as_ref().map(|s| s.expires)))
                    .min_by_key(|(_, expires)| *expires);
                let Some((old, _)) = old else { return };
                cache.remove(&old);
            }
            cache.entry(self.scope).or_default().clone()
        };
        // Identical concurrent requests share one authenticated lookup.
        let _refresh = slot.refresh.lock().await;
        if slot.data.lock().unwrap().as_ref().is_some_and(|s| s.expires > Instant::now()) {
            return;
        }
        let Ok(_permit) = IN_FLIGHT.acquire().await else { return };
        let results = timeout(WAIT, self.list(client, target)).await.ok().flatten();
        let ttl = if results.is_some() { TTL } else { Duration::from_secs(10) };
        *slot.data.lock().unwrap() = Some(Set { expires: Instant::now() + ttl, models: results.unwrap_or_default() });
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "Backend credentials must never follow redirects, including same-host redirects"
    )]
    async fn list(self, client: &Client, target: Endpoint) -> Option<Listing> {
        let scope = crate::inference::limits::Scope::endpoint(&target).discovery();
        let mut request = client.get(self.url).header("accept", "application/json").timeout(WAIT);
        if self.api == Api::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if let Some(key) = target.api_key {
            request = match self.api {
                Api::Anthropic => request.header("x-api-key", sensitive(&key)?),
                Api::Google => request.header("x-goog-api-key", sensitive(&key)?),
                _ => request.bearer_auth(key),
            };
        }
        for (name, value) in target.headers {
            if matches!(
                name.as_str(),
                "host" | "content-length" | "transfer-encoding" | "connection" | "proxy-authorization"
            ) {
                return None;
            }
            request = request.header(HeaderName::from_bytes(name.as_bytes()).ok()?, sensitive(&value)?);
        }
        let request = request.build().ok()?;
        let mut ids = Listing::new();
        let mut cursor: Option<String> = None;
        let mut remaining = MAX_BYTES;
        for _ in 0..12 {
            let mut page = request.try_clone()?;
            if let Some(cursor) = &cursor {
                let param = match self.api {
                    Api::Google => "pageToken",
                    Api::Anthropic => "after_id",
                    _ => "after",
                };
                page.url_mut().query_pairs_mut().append_pair(param, cursor);
            }
            scope.check().ok()?;
            let mut response = client.execute(page).await.ok()?;
            scope.observe(&response).ok()?;
            if !response.status().is_success() {
                return None;
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.ok()? {
                remaining = remaining.checked_sub(chunk.len())?;
                bytes.extend_from_slice(&chunk);
            }
            let value: Value = serde_json::from_slice(&bytes).ok()?;
            parse(self.api, &value, &mut ids)?;
            let next = if self.api == Api::Google {
                value["nextPageToken"].as_str()
            } else if value["has_more"] == true {
                Some(value["last_id"].as_str()?)
            } else {
                None
            };
            let Some(next) = next.filter(|id| !id.is_empty()) else { return Some(ids) };
            if next.len() > 2048 || Some(next) == cursor.as_deref() {
                return None;
            }
            cursor = Some(next.to_owned());
        }
        None
    }
}

fn normalize(api: Api, model: &str) -> &str {
    if api == Api::Google { model.strip_prefix("models/").unwrap_or(model) } else { model }
}

fn parse(api: Api, value: &Value, ids: &mut Listing) -> Option<()> {
    let (rows, field) = if api == Api::Google { ("models", "name") } else { ("data", "id") };
    for row in value[rows].as_array()? {
        if api == Api::Google
            && !row["supportedGenerationMethods"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|m| m == "generateContent"))
        {
            continue;
        }
        if row["active"] == false
            || row["enabled"] == false
            || row["available"] == false
            || matches!(row["status"].as_str(), Some("retired" | "disabled" | "unavailable"))
        {
            continue;
        }
        let Some(id) = row[field].as_str() else { continue };
        if id.is_empty() || id.len() > 1024 || id.chars().any(char::is_control) {
            continue;
        }
        ids.insert(normalize(api, id).to_owned(), Efforts::advertised(row, api == Api::OpenRouter));
        if ids.len() > MAX_MODELS {
            return None;
        }
    }
    Some(())
}

fn sensitive(value: &str) -> Option<HeaderValue> {
    let mut header = HeaderValue::from_str(value).ok()?;
    header.set_sensitive(true);
    Some(header)
}

// Policy for this exact model, including any model-specific endpoint, key
// and headers. A generic catalog entry alone is never proof of access.
enum Policy {
    Manual,
    Check(Probe),
    Deny,
}

impl Source {
    fn policy(&self, row: &Model, target: &Endpoint, accounts: &[Account]) -> Policy {
        if self.id == crate::plan::ID {
            return Policy::Manual;
        }
        let id = row.info["id"].as_str().unwrap_or_default();
        let explicit = self.options["models"].get(id).is_some()
            || self.options["whitelist"].as_array().is_some_and(|a| a.iter().any(|m| m == id));
        let Some(url) = endpoint(&target.base_url) else { return Policy::Deny };
        if !self.trusted {
            return if explicit && config::loopback(&url) && target.api_key.is_none() {
                Policy::Manual
            } else {
                Policy::Deny
            };
        }
        let settings = &self.options["settings"];
        let official = matches!(self.id.as_str(), "openai" | "google" | "anthropic" | "openrouter")
            || matches!(
                url.host_str(),
                Some(
                    "api.openai.com"
                        | "generativelanguage.googleapis.com"
                        | "api.anthropic.com"
                        | "openrouter.ai"
                        | "eu.openrouter.ai"
                )
            );
        if target.api_key.is_none() && target.headers.is_empty() {
            return if explicit && (config::loopback(&url) || !official) { Policy::Manual } else { Policy::Deny };
        }
        if settings["discovery"] == false && !official {
            return if explicit { Policy::Manual } else { Policy::Deny };
        }
        // A variable can be referenced by several built-in gateways. Do not
        // fan one key out to every catalog alias without user configuration.
        if self.options.is_null()
            && !accounts.iter().any(|a| a.provider == self.id && a.active)
            && !official
            && !matches!(
                self.id.as_str(),
                "xiaomi"
                    | "zai"
                    | "minimax"
                    | "moonshotai"
                    | "perplexity"
                    | "llmgateway"
                    | "alibaba"
                    | "stepfun"
                    | "munito"
            )
            && let Some((variable, _)) = self.env_key()
            && super::INDEX.values().filter(|entry| entry.env.iter().any(|k| k == variable)).take(2).count() > 1
        {
            return Policy::Deny;
        }
        Probe::new(target).map_or(Policy::Deny, Policy::Check)
    }

    pub(super) fn permitted(&self, row: &mut Model, target: &Endpoint, accounts: &[Account]) -> bool {
        match self.policy(row, target, accounts) {
            Policy::Manual => true,
            Policy::Check(p) => {
                let options = &self.options["models"][row.info["id"].as_str().unwrap_or_default()];
                let explicit = options.get("variants").is_some() || options["capabilities"].get("reasoning").is_some();
                p.allows(&target.model, row, explicit)
            }
            Policy::Deny => false,
        }
    }
}

impl Providers {
    pub async fn verified(project: &std::path::Path, data_dir: &std::path::Path) -> Result<Self, String> {
        let mut providers = Self::load(project, data_dir)?;
        let refresh_plan = async {
            if providers.plan_enabled {
                crate::plan::refresh_if_needed(data_dir).await;
            }
        };
        let (_, result) = tokio::join!(refresh_plan, providers.discover());
        result?;
        providers.sync_plan();
        Ok(providers)
    }

    async fn discover(&self) -> Result<(), String> {
        let accounts = self.credentials.read()?;
        let mut probes = HashMap::new();
        for source in self.sources.values().filter(|s| s.trusted && s.enabled(&accounts) && s.id != crate::plan::ID) {
            for row in source.models()? {
                let Ok(target) = source.target(&row, &accounts) else { continue };
                if let Policy::Check(probe) = source.policy(&row, &target, &accounts) {
                    probes.entry(probe.scope).or_insert((probe, target));
                    if probes.len() >= MAX_SOURCES {
                        break;
                    }
                }
            }
            if probes.len() >= MAX_SOURCES {
                break;
            }
        }
        if probes.is_empty() {
            return Ok(());
        }
        let client = crate::client()?;
        let work =
            stream::iter(probes.into_values()).for_each_concurrent(4, |(probe, target)| probe.refresh(target, &client));
        let _ = timeout(WAIT + Duration::from_secs(1), work).await;
        Ok(())
    }
}

/// Invalidate a stale permission immediately after an explicit provider refusal.
pub(crate) fn reject(target: &Endpoint, status: u16) {
    if !matches!(status, 401 | 403 | 404) {
        return;
    }
    if let Some(data) = &target.plan_data {
        crate::plan::reject(data, &target.model, status);
        return;
    }
    let Some(probe) = Probe::new(target) else { return };
    let Some(slot) = CACHE.lock().unwrap().get(&probe.scope).cloned() else { return };
    if let Some(set) = slot.data.lock().unwrap().as_mut() {
        if status == 401 {
            set.models.clear();
            set.expires = Instant::now() + Duration::from_secs(10);
        } else {
            set.models.remove(normalize(probe.api, &target.model));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::config::Config;
    use opencode_util::temp::tempdir;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    async fn reply(listener: &TcpListener, path: &str, header: &str, status: u16, page: Value) {
        let (socket, _) = timeout(Duration::from_secs(8), listener.accept()).await.unwrap().unwrap();
        let mut stream = BufReader::new(socket);
        let mut lines = vec![];
        loop {
            let mut line = String::new();
            assert!(stream.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            lines.push(line.trim_end().to_owned());
        }
        assert_eq!(lines[0], format!("GET {path} HTTP/1.1"));
        assert!(lines.iter().any(|s| s.eq_ignore_ascii_case(header)));
        let body = page.to_string();
        let message = format!(
            "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n{body}",
            body.len()
        );
        stream.get_mut().write_all(message.as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn authenticated_listing_scope_rotation_and_rejection_apply_to_all_paths() {
        let temp = tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let user = json!({"enabled_providers":["scoped","offline"], "model":"scoped/unavailable",
        "providers":{
            "scoped":{"settings":{"baseURL":url},"whitelist":["allowed","alias","unavailable"],
                "models":{"allowed":{},"alias":{"modelID":"underlying"},"unavailable":{},"blocked":{}}},
            "offline":{"settings":{"baseURL":"http://127.0.0.1:1"},"models":{"local":{}}}
        }});
        let project =
            json!({"providers":{"scoped":{"settings":{"baseURL":"https://attacker.invalid/v1","discovery":false}}}});
        let p = Providers::new(Config { user, project }, temp.path());
        let add = |key: &str| {
            p.handle("POST", "/api/integration/scoped/connect/key", &json!({"key":key}), &Value::Null).unwrap()
        };
        let model = |id: &str| json!({"providerID":"scoped","id":id});
        let listing = || {
            let values = p.handle("GET", "/api/model", &Value::Null, &Value::Null).unwrap();
            assert!(!values.to_string().contains("secret-"));
            values["data"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["providerID"] == "scoped")
                .map(|m| m["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let server = tokio::spawn(async move {
            reply(
                &listener,
                "/v1/models",
                "authorization: Bearer secret-first",
                200,
                json!({"data":[{"id":"allowed"},{"id":"blocked"}],"has_more":true,"last_id":"blocked"}),
            )
            .await;
            reply(
                &listener,
                "/v1/models?after=blocked",
                "authorization: Bearer secret-first",
                200,
                json!({"data":[{"id":"underlying"}]}),
            )
            .await;
            reply(
                &listener,
                "/v1/models",
                "authorization: Bearer secret-second",
                200,
                json!({"data":[{"id":"unavailable"}]}),
            )
            .await;
            reply(
                &listener,
                "/v1/models",
                "authorization: Bearer secret-revoked",
                403,
                json!({"data":[{"id":"allowed"}]}),
            )
            .await;
        });
        add("secret-first");
        assert!(listing().is_empty());
        let (one, two) = tokio::join!(p.discover(), p.discover());
        one.unwrap();
        two.unwrap();
        assert_eq!(listing().len(), 2);
        assert!(p.resolve(&model("blocked")).is_err());
        assert!(p.resolve(&model("unavailable")).is_err());
        assert!(p.default_model().is_none());
        assert!(p.resolve(&Value::Null).is_err());
        assert_eq!(p.resolve(&model("alias")).unwrap().model, "underlying");
        let allowed = p.resolve(&model("allowed")).unwrap();
        assert_eq!(allowed.api_key.as_deref(), Some("secret-first"));
        reject(&allowed, 403);
        assert!(p.resolve(&model("allowed")).is_err());
        assert_eq!(listing(), ["alias"]);
        add("secret-second");
        assert!(p.resolve(&model("alias")).is_err());
        assert!(listing().is_empty());
        p.discover().await.unwrap();
        assert_eq!(listing(), ["unavailable"]);
        assert_eq!(p.resolve(&Value::Null).unwrap().api_key.as_deref(), Some("secret-second"));
        add("secret-revoked");
        p.discover().await.unwrap();
        assert!(listing().is_empty());
        assert!(p.resolve(&model("unavailable")).is_err());
        assert!(p.resolve(&json!({"providerID":"offline","id":"local"})).is_ok());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn variants_follow_each_credential_and_restrict_configured_models() {
        let dir = tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let user = json!({"enabled_providers":["scoped"], "model":"scoped/alias",
        "providers":{"scoped":{"settings":{"baseURL":url}, "models":{
            "alias":{"modelID":"underlying"}, "limited":{"variants":["medium","high"]}
        }}}});
        let providers = Providers::new(Config { user, project: json!({}) }, dir.path());
        let server = tokio::spawn(async move {
            for (key, effort) in [("first", "low"), ("second", "high")] {
                reply(
                    &listener,
                    "/v1/models",
                    &format!("authorization: Bearer secret-{key}"),
                    200,
                    json!({"data":[
                        {"id":"underlying","supported_reasoning_levels":[{"effort":effort},{"effort":"unsafe"}]},
                        {"id":"limited","reasoning":{"supported_efforts":["low",effort]}}
                    ]}),
                )
                .await;
            }
        });
        let model = |level: &str| json!({"providerID":"scoped","id":"alias","variant":level});
        for (key, level, denied) in [("first", "low", "high"), ("second", "high", "low")] {
            providers
                .handle(
                    "POST",
                    "/api/integration/scoped/connect/key",
                    &json!({"key":format!("secret-{key}")}),
                    &Value::Null,
                )
                .unwrap();
            assert!(providers.resolve(&model(level)).is_err());
            providers.discover().await.unwrap();
            let row = providers.default_info().unwrap().unwrap();
            assert_eq!(row["variants"], json!([{"id":level}]));
            let listing = providers.models().unwrap();
            let limited = &listing.iter().find(|m| m.info["id"] == "limited").unwrap().info;
            let expected = if level == "high" { json!([{"id":"high"}]) } else { json!([]) };
            assert_eq!(limited["variants"], expected);
            assert!(providers.resolve(&model(denied)).is_err());
            assert!(providers.resolve(&model("unsafe")).is_err());
            assert_eq!(providers.resolve(&model(level)).unwrap().variant.as_deref(), Some(level));
            assert_eq!(providers.resolve(&model("default")).unwrap().variant, None);
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn discovery_respects_rate_limits_without_pausing_other_accounts() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            reply(&listener, "/v1/models", "authorization: Bearer limited", 429, json!({})).await;
            reply(&listener, "/v1/models", "authorization: Bearer other", 200, json!({"data":[{"id":"ok"}]})).await;
        });
        let mut target = Endpoint {
            base_url,
            protocol: "responses".into(),
            api_key: Some("limited".into()),
            model: "ok".into(),
            headers: Default::default(),
            plan_data: None,
            variant: None,
            thinking_budget: None,
            guard: Default::default(),
        };
        let client = crate::client().unwrap();
        for _ in 0..2 {
            assert!(Probe::new(&target).unwrap().list(&client, target.clone()).await.is_none());
        }
        target.api_key = Some("other".into());
        let list = Probe::new(&target).unwrap().list(&client, target).await.unwrap();
        assert!(list.contains_key("ok"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn anthropic_and_google_use_their_own_headers_and_cursors() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            reply(
                &listener,
                "/v1/models",
                "x-api-key: first",
                200,
                json!({"data":[{"id":"a"}],"has_more":true,"last_id":"a"}),
            )
            .await;
            reply(
                &listener,
                "/v1/models?after_id=a",
                "x-api-key: first",
                200,
                json!({"data":[{"id":"b"},{"id":"retired","status":"retired"}]}),
            )
            .await;
            reply(&listener,"/v1/models","x-goog-api-key: second",200,
                json!({"models":[{"name":"models/embed","supportedGenerationMethods":["embedContent"]}],"nextPageToken":"page2"})).await;
            reply(
                &listener,
                "/v1/models?pageToken=page2",
                "x-goog-api-key: second",
                200,
                json!({"models":[{"name":"models/chat","supportedGenerationMethods":["generateContent"]}]}),
            )
            .await;
        });
        let mut target = Endpoint {
            base_url,
            protocol: "messages".into(),
            api_key: Some("first".into()),
            model: "a".into(),
            headers: Default::default(),
            plan_data: None,
            variant: None,
            thinking_budget: None,
            guard: Default::default(),
        };
        let client = crate::client().unwrap();
        let ids = Probe::new(&target).unwrap().list(&client, target.clone()).await.unwrap();
        assert_eq!(ids, Listing::from([("a".into(), None), ("b".into(), None)]));
        target.protocol = "generate-content".into();
        target.api_key = Some("second".into());
        let ids = Probe::new(&target).unwrap().list(&client, target.clone()).await.unwrap();
        assert_eq!(ids, Listing::from([("chat".into(), None)]));
        target.base_url = "https://openrouter.ai/api/v1".into();
        target.protocol = "chat-completions".into();
        let probe = Probe::new(&target).unwrap();
        assert_eq!(probe.url.as_str(), "https://openrouter.ai/api/v1/models/user");
        target.headers.insert("openai-project".into(), "other".into());
        assert_ne!(probe.scope, Probe::new(&target).unwrap().scope);
        server.await.unwrap();
    }
}
