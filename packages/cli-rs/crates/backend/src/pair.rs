//! Pair only through this service's existing loopback listener. Capabilities
//! expire in memory. A browser can consume a link for a read-only snapshot
//! without receiving a token, a cookie or the local service password.
use crate::service::{Reply, VERSION, reply};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, header::HeaderMap};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const LINK: Duration = Duration::from_secs(300);
const SESSION: Duration = Duration::from_secs(3600);
const MAX_LINKS: usize = 32;
const MAX_SESSIONS: usize = 16;

#[derive(Default)]
pub(crate) struct Pairing(Mutex<Grants>);

#[derive(Default)]
struct Grants {
    codes: HashMap<[u8; 32], Instant>,
    sessions: HashMap<[u8; 32], Instant>,
}

fn key(data: &[u8]) -> [u8; 32] {
    digest(&SHA256, data).as_ref().try_into().expect("SHA-256 length")
}

fn random<const N: usize>() -> Option<String> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

fn token_auth(token: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("opencode:{token}")))
}

fn only<'a>(headers: &'a HeaderMap, name: &'static str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn local<B>(request: &Request<B>, url: &str) -> bool {
    let headers = request.headers();
    if request.uri().authority().is_some()
        || headers.keys().any(|h| {
            matches!(h.as_str(), "origin" | "forwarded" | "purpose" | "sec-purpose" | "x-purpose" | "x-moz")
                || h.as_str().starts_with("x-forwarded-")
        })
    {
        return false;
    }
    let Some(port) = url.strip_prefix("http://127.0.0.1:") else { return false };
    only(headers, "host")
        .and_then(|h| h.rsplit_once(':'))
        .is_some_and(|(host, p)| (host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")) && p == port)
}

fn browser(headers: &HeaderMap) -> bool {
    only(headers, "sec-fetch-site") == Some("none")
        && only(headers, "sec-fetch-mode") == Some("navigate")
        && only(headers, "sec-fetch-dest") == Some("document")
        && only(headers, "sec-fetch-user") == Some("?1")
}

fn native(headers: &HeaderMap) -> bool {
    !headers.contains_key("sec-fetch-site")
        && !headers.contains_key("sec-fetch-dest")
        && !headers.contains_key("sec-fetch-user")
        && !headers.contains_key("referer")
        && (!headers.contains_key("sec-fetch-mode") || only(headers, "sec-fetch-mode") == Some("cors"))
}

fn unavailable() -> Reply {
    reply(
        401,
        json!({"_tag":"UnauthorizedError","message":"Pairing link expired or already used. Open Pair again for a new link."}),
    )
}

// A paired client can monitor and stop work, but must never inherit owner
// credentials. Use an allowlist so adding a new route cannot widen the grant.
// Session routing validates the ID before doing either operation.
pub(crate) fn permits<B>(req: &Request<B>) -> bool {
    match (req.method().as_str(), req.uri().path()) {
        ("GET", "/api/info" | "/api/session/active") => true,
        ("POST", path) => matches!(
            path.strip_prefix("/api/session/").and_then(|rest| rest.split_once('/')),
            Some((sid, "wait" | "interrupt")) if sid.starts_with("ses_")
        ),
        _ => false,
    }
}

impl Pairing {
    pub(crate) fn authorized<B>(&self, req: &Request<B>, url: &str) -> bool {
        let Some(auth) = only(req.headers(), "authorization") else { return false };
        if !local(req, url) || !native(req.headers()) || !auth.starts_with("Basic ") {
            return false;
        }
        let mut grants = self.0.lock().unwrap();
        let now = Instant::now();
        grants.sessions.retain(|_, until| *until > now);
        grants.sessions.contains_key(&key(auth.as_bytes()))
    }

    // Handle connect paths before the ordinary route tracer, even on errors.
    pub(crate) fn handle<B>(
        &self,
        req: &Request<B>,
        url: &str,
        primary: &str,
        active: impl FnOnce() -> usize,
    ) -> Option<Reply> {
        let path = req.uri().path();
        if path != "/api/pair" && !path.starts_with("/auth/connect/") {
            return None;
        }
        let headers = req.headers();
        if !local(req, url) || req.uri().query().is_some() {
            return Some(reply(
                403,
                json!({"_tag":"ForbiddenError","message":"Pair using a direct loopback connection."}),
            ));
        }
        if path == "/api/pair" {
            // A temporary session must not mint another link to extend itself.
            if req.method() != "POST" || !native(headers) || only(headers, "authorization") != Some(primary) {
                return Some(reply(401, json!({"_tag":"UnauthorizedError","message":"Pair from the local terminal."})));
            }
            return Some(self.issue());
        }
        let code = path.strip_prefix("/auth/connect/").unwrap();
        if req.method() != "GET" || code.len() != 22 {
            return Some(unavailable());
        }
        let accept = only(headers, "accept").unwrap_or("");
        let html = accept.contains("text/html");
        let json = !headers.contains_key("accept") || accept == "*/*" || accept.contains("application/json");
        if (html && !browser(headers)) || (!html && (!native(headers) || !json)) {
            return Some(reply(
                403,
                json!({"_tag":"ForbiddenError","message":"Open the pairing link directly on this device."}),
            ));
        }
        Some(self.redeem(code, html, active))
    }

    fn issue(&self) -> Reply {
        let mut grants = self.0.lock().unwrap();
        let now = Instant::now();
        grants.codes.retain(|_, until| *until > now);
        if grants.codes.len() == MAX_LINKS {
            return reply(400, json!({"message":"Too many pending links. Wait five minutes and try again."}));
        }
        let Some(code) = random::<16>() else {
            return reply(500, json!({"message":"Cannot generate a pairing code."}));
        };
        grants.codes.insert(key(code.as_bytes()), now + LINK);
        reply(200, json!({"code":code,"expires_in":LINK.as_secs()}))
    }

    fn redeem(&self, code: &str, html: bool, active: impl FnOnce() -> usize) -> Reply {
        // Remove under the same lock as the expiry check. Racing requests
        // can never both redeem a code, including across HTML and JSON.
        let mut grants = self.0.lock().unwrap();
        let now = Instant::now();
        if grants.codes.remove(&key(code.as_bytes())).is_none_or(|until| until <= now) {
            return unavailable();
        }
        if html {
            drop(grants);
            return snapshot(active());
        }
        grants.sessions.retain(|_, until| *until > now);
        if grants.sessions.len() == MAX_SESSIONS {
            return reply(
                403,
                json!({"_tag":"ForbiddenError","message":"Pairing session limit reached. Stop and restart the service to revoke all sessions."}),
            );
        }
        let Some(token) = random::<32>() else {
            return reply(500, json!({"message":"Cannot generate a pairing session."}));
        };
        grants.sessions.insert(key(token_auth(&token).as_bytes()), now + SESSION);
        reply(200, json!({"token":token}))
    }
}

fn snapshot(active: usize) -> Reply {
    // Only a compile-time version and aggregate count go into this page.
    let html = format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="dark light"><title>AgentXCode · Local status</title></head>
<body><main><h1>AgentXCode</h1>
<p>Connected to the local service on this device.</p>
<dl><dt>Service</dt><dd>Online</dd><dt>Version</dt><dd>{VERSION}</dd><dt>Active sessions</dt><dd>{active}</dd></dl>
<p>This is a read-only snapshot. The link has been used. Open Pair again in the terminal to get a new link.</p>
</main></body></html>"#
    );
    Response::builder()
        .status(200)
        .header("content-type", "text/html; charset=utf-8")
        .header("cache-control", "no-store")
        .header(
            "content-security-policy",
            "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; sandbox",
        )
        .header("x-frame-options", "DENY")
        .header("x-content-type-options", "nosniff")
        .header("cross-origin-resource-policy", "same-origin")
        .header("referrer-policy", "no-referrer")
        .body(Full::new(Bytes::from(html)).boxed_unsync())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const LOCAL: &str = "http://127.0.0.1:23456";
    const OWNER: &str = "Basic private-fixture";

    fn request() -> Request<()> {
        Request::post("/api/pair").header("host", "127.0.0.1:23456").header("authorization", OWNER).body(()).unwrap()
    }

    fn redeem(code: &str) -> Request<()> {
        Request::get(format!("/auth/connect/{code}"))
            .header("host", "localhost:23456")
            .header("accept", "application/json")
            .body(())
            .unwrap()
    }

    fn open(code: &str) -> Request<()> {
        Request::get(format!("/auth/connect/{code}"))
            .header("host", "localhost:23456")
            .header("accept", "text/html,application/xhtml+xml,*/*")
            .header("sec-fetch-site", "none")
            .header("sec-fetch-dest", "document")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-user", "?1")
            .body(())
            .unwrap()
    }

    fn run(pair: &Pairing, req: &Request<()>) -> Reply {
        pair.handle(req, LOCAL, OWNER, || 7).unwrap()
    }

    async fn unpack(response: Reply) -> Value {
        assert_eq!(response.headers()["cache-control"], "no-store");
        let raw = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&raw).unwrap()
    }

    async fn issue(pairing: &Pairing) -> String {
        let response = run(pairing, &request());
        assert_eq!(response.status(), 200);
        let link = unpack(response).await;
        #[cfg(feature = "wire-tests")]
        serde_json::from_value::<opencode_api_types::ServerPairOutput>(link.clone()).unwrap();
        assert_eq!(link["expires_in"], 300);
        let code = link["code"].as_str().unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(code).unwrap().len(), 16);
        code.to_string()
    }

    #[tokio::test]
    async fn session_is_temporary_and_cannot_mint_more_codes() {
        let pairing = Pairing::default();
        let mut missing = request();
        missing.headers_mut().remove("authorization");
        assert_eq!(run(&pairing, &missing).status(), 401);
        let code = issue(&pairing).await;
        let req = redeem(&code);
        let session = unpack(run(&pairing, &req)).await;
        #[cfg(feature = "wire-tests")]
        serde_json::from_value::<opencode_api_types::ServerConnectOutput>(session.clone()).unwrap();
        let token = session["token"].as_str().unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(token).unwrap().len(), 32);
        assert_eq!(run(&pairing, &req).status(), 401);
        assert_eq!(run(&pairing, &open(&code)).status(), 401);
        let mut paired = request();
        paired.headers_mut().insert("authorization", token_auth(token).parse().unwrap());
        assert_eq!(run(&pairing, &paired).status(), 401);
        *paired.uri_mut() = "/api/info".parse().unwrap();
        *paired.method_mut() = hyper::Method::GET;
        assert!(pairing.authorized(&paired, LOCAL));
        assert!(!pairing.authorized(&paired, "http://127.0.0.1:8000"));
        assert!(!Pairing::default().authorized(&paired, LOCAL));
        pairing.0.lock().unwrap().sessions.values_mut().for_each(|expires| *expires = Instant::now());
        assert!(!pairing.authorized(&paired, LOCAL));
    }

    #[tokio::test]
    async fn interactive_browser_opens_one_read_only_snapshot() {
        let pairing = Pairing::default();
        let code = issue(&pairing).await;
        for (key, value) in [
            ("host", "external.example:23456"),
            ("host", "localhost:23457"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-mode", "no-cors"),
            ("sec-fetch-dest", "iframe"),
            ("sec-fetch-user", "?0"),
            ("origin", "null"),
            ("purpose", "prefetch"),
            ("sec-purpose", "prefetch;prerender"),
            ("x-forwarded-host", "localhost:23456"),
            ("forwarded", "for=localhost"),
        ] {
            let mut req = open(&code);
            req.headers_mut().insert(key, value.parse().unwrap());
            assert_eq!(run(&pairing, &req).status(), 403, "{key}");
        }
        let mut req = open(&code);
        req.headers_mut().remove("sec-fetch-user");
        assert_eq!(run(&pairing, &req).status(), 403);
        req.headers_mut().remove("accept");
        assert_eq!(run(&pairing, &req).status(), 403);
        let response = run(&pairing, &open(&code));
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        assert_eq!(response.headers()["x-frame-options"], "DENY");
        assert!(response.headers().get("set-cookie").is_none());
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let text = std::str::from_utf8(&bytes).unwrap();
        for visible in ["AgentXCode", VERSION, "Online", "Active sessions", "<dd>7</dd>"] {
            assert!(text.contains(visible));
        }
        for private in [&code[..], OWNER, "token", "http:", "https:", "<script", "href="] {
            assert!(!text.contains(private));
        }
        assert!(pairing.0.lock().unwrap().sessions.is_empty());
        assert_eq!(run(&pairing, &redeem(&code)).status(), 401);
    }

    #[tokio::test]
    async fn redemption_is_atomic_bounded_and_expires() {
        let pairing = Pairing::default();
        let expired = issue(&pairing).await;
        pairing.0.lock().unwrap().codes.values_mut().for_each(|expires| *expires = Instant::now());
        assert_eq!(run(&pairing, &redeem(&expired)).status(), 401);
        let code = issue(&pairing).await;
        std::thread::scope(|scope| {
            let browser = scope.spawn(|| run(&pairing, &open(&code)).status().as_u16());
            let api = scope.spawn(|| run(&pairing, &redeem(&code)).status().as_u16());
            let mut results = [browser.join().unwrap(), api.join().unwrap()];
            results.sort_unstable();
            assert_eq!(results, [200, 401]);
        });
        for _ in 0..MAX_LINKS {
            issue(&pairing).await;
        }
        assert_eq!(run(&pairing, &request()).status(), 400);
    }
}
