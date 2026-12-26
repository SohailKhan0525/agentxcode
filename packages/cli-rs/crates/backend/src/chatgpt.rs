//! Open-source Sign in with ChatGPT. This is a public OAuth client. Never
//! export these records via the API-key store or log an authorization URL.
//! https://developers.openai.com/siwc/token-sharing-open-source/sign-in
mod id_token;
mod store;
#[cfg(test)]
mod tests;
mod transport;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::Guard;
use url::Url;

type Result<T> = std::result::Result<T, String>;
const ISSUER: &str = "https://auth.openai.com";
const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const RESOURCE: &str = "https://api.openai.com/v1";
const DYNAMIC: &str = "dynamic_agent_client";
const DIRECT: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const REAUTH: &str = "Use /connect to sign in with ChatGPT again.";
const NO_PLAN: &str = "ChatGPT plan usage was not authorized. Use /connect to grant permission or choose an API key.";
const BAD_TOKEN: &str = "The ChatGPT token response was incomplete. Use /connect to try again.";
const CHANGED: &str = "The ChatGPT account changed during sign-in. Start a new sign-in.";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn random() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| "Cannot generate secure sign-in parameters")?;
    Ok(B64.encode(bytes))
}

fn sha256(value: &str) -> digest::Digest {
    digest::digest(&digest::SHA256, value.as_bytes())
}

#[derive(Serialize, Deserialize)]
struct Profile {
    revision: String,
    ext_agent_host_id: String,
    account: Option<Account>,
    // Only used to retry invalid_grant after an initial registration.
    // It has no subject, credentials or permissions.
    retry_client: Option<String>,
}

impl Profile {
    fn new() -> Self {
        Self {
            revision: opencode_local::id::v4(),
            ext_agent_host_id: format!("urn:uuid:{}", opencode_local::id::v4()),
            account: None,
            retry_client: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Account {
    client_id: String,
    subject: String,
    email: Option<String>,
    session: Option<Session>,
}

#[derive(Serialize, Deserialize)]
struct Session {
    id_token: String,
    access_token: String,
    refresh_token: Option<String>,
    expires_at: u64,
    refresh_after: u64,
    scopes: Vec<String>,
}

impl Session {
    fn granted(&self) -> bool {
        self.scopes.iter().any(|scope| scope == DIRECT)
    }

    fn usable(&self, time: u64) -> bool {
        self.granted() && (self.expires_at > time || self.refresh_token.is_some())
    }
}

#[derive(Deserialize)]
struct Grant {
    access_token: String,
    token_type: String,
    expires_in: u64,
    id_token: Option<String>,
    refresh_token: Option<String>,
    scope: Option<String>,
    earliest_refresh_at: Option<serde_json::Value>,
}

impl Grant {
    fn session(self, previous: Option<&Session>, time: u64) -> Result<Session> {
        if !self.token_type.eq_ignore_ascii_case("Bearer")
            || self.expires_in == 0
            || !valid_secret(&self.access_token)
            || self.refresh_token.as_deref().is_some_and(|s| !valid_secret(s))
        {
            return Err(BAD_TOKEN.into());
        }
        // Never replace a verified identity hint from a refresh response.
        let id_token = match previous {
            Some(old) => old.id_token.clone(),
            None => self.id_token.filter(|s| valid_secret(s)).ok_or(BAD_TOKEN)?,
        };
        let scopes = match self.scope {
            Some(raw) => raw.split_ascii_whitespace().map(str::to_string).collect(),
            None => previous.map(|old| old.scopes.clone()).unwrap_or_default(),
        };
        let expires_at = time.checked_add(self.expires_in).ok_or(BAD_TOKEN)?;
        let earliest = self.earliest_refresh_at.and_then(|v| v.as_u64()).unwrap_or(0);
        let refresh_after = expires_at.saturating_sub(60).max(earliest.min(expires_at));
        Ok(Session {
            id_token,
            access_token: self.access_token,
            refresh_token: self.refresh_token,
            expires_at,
            refresh_after,
            scopes,
        })
    }
}

fn valid_secret(value: &str) -> bool {
    !value.is_empty() && value.len() <= 65536 && value.bytes().all(|b| b.is_ascii_graphic())
}

pub struct Attempt {
    pub url: String,
    pub state: String,
    nonce: String,
    verifier: String,
    redirect_uri: String,
    client_id: Option<String>,
    revision: String,
    started: Instant,
}

pub fn begin(data: &Path, redirect_uri: &str) -> Result<Attempt> {
    authorize(data, redirect_uri, false)
}

pub fn begin_new(data: &Path, redirect_uri: &str) -> Result<Attempt> {
    authorize(data, redirect_uri, true)
}

fn authorize(data: &Path, redirect_uri: &str, new_account: bool) -> Result<Attempt> {
    let port = redirect_uri
        .strip_prefix("http://127.0.0.1:")
        .and_then(|uri| uri.strip_suffix("/auth/callback"))
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p > 0);
    if !port.is_some_and(|port| redirect_uri == format!("http://127.0.0.1:{port}/auth/callback")) {
        return Err("Expected a private ChatGPT callback on 127.0.0.1".into());
    }
    let profile = Guard::begin(data)?.profile;
    let saved = profile.account.as_ref();
    if new_account && saved.is_some_and(|a| a.session.is_some()) {
        return Err("Sign out of ChatGPT before adding another account.".into());
    }
    let selected = saved.filter(|_| !new_account);
    let client = selected.map(|a| a.client_id.clone()).or(profile.retry_client);
    let state = random()?;
    let nonce = random()?;
    let verifier = random()?;
    let mut url = AUTHORIZE.parse::<Url>().expect("fixed authorization endpoint");
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("client_id", client.as_deref().unwrap_or(DYNAMIC))
            .append_pair("ext_agent_host_id", &profile.ext_agent_host_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", SCOPES)
            .append_pair("resource", RESOURCE)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &B64.encode(sha256(&verifier)));
        if client.is_none() {
            params.append_pair("agent_name_hint", "AGENTX CODE");
        }
        // The TUI may display this URL for manual browser sign-in. Keep
        // token and account hints out of the URL, even on reauthorization.
        if selected.and_then(|a| a.session.as_ref()).is_some_and(|s| !s.granted()) {
            params.append_pair("prompt", "consent");
        }
    }
    Ok(Attempt {
        url: url.into(),
        state,
        nonce,
        verifier,
        redirect_uri: redirect_uri.into(),
        client_id: client,
        revision: profile.revision,
        started: Instant::now(),
    })
}

impl Attempt {
    fn callback<'a>(&self, query: &'a HashMap<String, String>) -> Result<(&'a str, String)> {
        if self.started.elapsed() >= Duration::from_secs(600)
            || query.get("state") != Some(&self.state)
            || query.get("iss").is_some_and(|s| s != ISSUER)
        {
            return Err("ChatGPT sign-in expired or could not be verified.".into());
        }
        if query.contains_key("error") {
            return Err("ChatGPT sign-in was declined or interrupted.".into());
        }
        let code = query.get("code").filter(|s| valid_secret(s)).ok_or("Missing ChatGPT authorization code")?;
        let returned = query.get("client_id");
        if self.client_id.is_some() && returned.is_some() && returned != self.client_id.as_ref() {
            return Err(CHANGED.into());
        }
        let id = self
            .client_id
            .as_ref()
            .or(returned)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 512
                    && *s != DYNAMIC
                    && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            })
            .ok_or("Missing issued ChatGPT client ID")?;
        Ok((code, id.clone()))
    }
}

pub async fn complete(data: &Path, attempt: Attempt, query: &HashMap<String, String>) -> Result<()> {
    let (code, client) = attempt.callback(query)?;
    let mut guard = Guard::acquire(data).await?;
    if guard.profile.revision != attempt.revision {
        return Err(CHANGED.into());
    }
    let time = now();
    let grant = transport::exchange(&[
        ("grant_type", "authorization_code"),
        ("client_id", &client),
        ("code", code),
        ("code_verifier", &attempt.verifier),
        ("redirect_uri", &attempt.redirect_uri),
        ("resource", RESOURCE),
    ])
    .await?;
    let Some(grant) = grant else {
        if attempt.client_id.is_none() {
            guard.profile.retry_client = Some(client);
            guard.save()?;
        }
        return Err(REAUTH.into());
    };
    let session = grant.session(None, time)?;
    let keys = transport::keys().await?;
    let (subject, email) =
        id_token::verify(&session.id_token, &keys, &client, &attempt.nonce, &session.access_token, now())?;
    if let Some(previous) = guard.profile.account.as_ref() {
        if previous.client_id == client && previous.subject != subject {
            return Err(CHANGED.into());
        }
        if previous.client_id != client && previous.session.is_some() {
            return Err(CHANGED.into());
        }
    }
    let enabled = session.granted();
    guard.profile.account = Some(Account { client_id: client, subject, email, session: Some(session) });
    guard.profile.retry_client = None;
    guard.save()?;
    if enabled { Ok(()) } else { Err(NO_PLAN.into()) }
}

pub(crate) fn protect_tokens(data: &Path, guard: &mut crate::inference::Guard) {
    if let Some(session) = store::current(data).ok().flatten().and_then(|p| p.account?.session) {
        guard.add(&session.access_token);
        guard.add(&session.id_token);
        if let Some(token) = session.refresh_token {
            guard.add(&token);
        }
    }
}

pub fn connected(data: &Path) -> bool {
    store::current(data)
        .ok()
        .flatten()
        .and_then(|p| p.account)
        .and_then(|a| a.session)
        .is_some_and(|session| session.usable(now()))
}

pub fn registration(data: &Path) -> Option<String> {
    Some(store::current(data).ok()??.account?.client_id)
}

pub(crate) fn plan_binding(data: &Path) -> Option<(String, String)> {
    let account = store::current(data).ok()??.account?;
    account.session?;
    Some((account.client_id, account.subject))
}

pub fn account_label(data: &Path) -> Option<String> {
    let account = store::current(data).ok()??.account?;
    account.session?;
    Some(account.email.unwrap_or_else(|| "ChatGPT".into()))
}

pub async fn access_token(data: &Path) -> Result<String> {
    let mut guard = Guard::acquire(data).await?;
    let account = guard.profile.account.as_mut().ok_or(REAUTH)?;
    let session = account.session.as_ref().ok_or(REAUTH)?;
    if !session.granted() {
        return Err(NO_PLAN.into());
    }
    let time = now();
    if time < session.refresh_after || (session.refresh_token.is_none() && time < session.expires_at) {
        return Ok(session.access_token.clone());
    }
    let refresh = session.refresh_token.as_deref().ok_or(REAUTH)?;
    let grant = transport::exchange(&[
        ("grant_type", "refresh_token"),
        ("client_id", &account.client_id),
        ("refresh_token", refresh),
        ("resource", RESOURCE),
    ])
    .await?;
    let Some(grant) = grant else {
        account.session = None;
        guard.save()?;
        return Err(REAUTH.into());
    };
    let next = grant.session(Some(session), time)?;
    let token = next.granted().then(|| next.access_token.clone());
    account.session = Some(next);
    guard.save()?;
    token.ok_or_else(|| NO_PLAN.into())
}

pub async fn logout(data: &Path) -> Result<()> {
    let mut guard = Guard::acquire(data).await?;
    let revoked = if let Some(account) = guard.profile.account.as_mut()
        && let Some(refresh) = account.session.take().and_then(|s| s.refresh_token)
    {
        transport::revoke(&account.client_id, &refresh).await
    } else {
        true
    };
    guard.profile.retry_client = None;
    guard.save()?;
    if revoked {
        Ok(())
    } else {
        Err("Signed out locally. Remote revocation was not confirmed. Disconnect this app in ChatGPT Settings.".into())
    }
}
