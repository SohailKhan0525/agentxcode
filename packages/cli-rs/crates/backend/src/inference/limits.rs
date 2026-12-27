//! Service-local backpressure. No credentials, bodies or server-provided messages are cached.
//! Listing models uses a separate bucket so a rejected prompt cannot switch the selected account.
use super::Endpoint;
use reqwest::header::RETRY_AFTER;
use ring::digest::{Context, SHA256};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Semaphore;

const MAX_SCOPES: usize = 128;
const DEFAULT_WAIT: u64 = 60;

pub(crate) const PARALLEL: &str = "AGENTXCODE_MAX_PARALLEL_REQUESTS";
pub(crate) fn parallelism() -> Option<usize> {
    match std::env::var_os(PARALLEL) {
        None => Some(3),
        Some(value) => value.to_str()?.parse().ok().filter(|n| (1..=3).contains(n)),
    }
}

pub(super) static REQUESTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(parallelism().unwrap_or(1)));

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(crate) struct Scope {
    id: [u8; 32],
    listing: bool,
    plan: bool,
}

#[derive(Clone, Copy)]
struct Delay {
    until: Instant,
    status: u16,
}

static PAUSES: LazyLock<Mutex<HashMap<Scope, Delay>>> = LazyLock::new(Default::default);

impl Scope {
    fn new<'a>(values: impl Iterator<Item = &'a str>, plan: bool) -> Self {
        let mut digest = Context::new(&SHA256);
        for value in values {
            digest.update(&(value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
        Self { id: digest.finish().as_ref().try_into().expect("SHA-256 length"), plan, listing: false }
    }

    pub(crate) fn inference(target: &Endpoint) -> Result<Self, String> {
        if let Some(data) = &target.plan_data {
            let identity = crate::plan::identity(data).ok_or("Reconnect your ChatGPT plan with /connect.")?;
            return Ok(Self::plan(&identity));
        }
        Ok(Self::endpoint(target))
    }

    pub(crate) fn endpoint(target: &Endpoint) -> Self {
        let origin = crate::providers::endpoint(&target.base_url)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default();
        let headers = target.headers.iter().flat_map(|(key, value)| [key.as_str(), value.as_str()]);
        // Model, variant and path changes must not restart an account's cooldown.
        Self::new(std::iter::once(origin.as_str()).chain(target.api_key.as_deref()).chain(headers), false)
    }

    pub(crate) fn plan(registration: &str) -> Self {
        Self::new(std::iter::once(registration), true)
    }

    pub(crate) fn discovery(self) -> Self {
        Self { listing: true, ..self }
    }

    pub(crate) fn check(self) -> Result<(), String> {
        let now = Instant::now();
        let mut pauses = PAUSES.lock().unwrap();
        pauses.retain(|_, delay| delay.until > now);
        if let Some(delay) = pauses.get(&self) {
            return Err(self.hint(*delay, now));
        }
        if pauses.len() >= MAX_SCOPES {
            return Err("Too many provider cooldowns. Wait before trying again.".into());
        }
        Ok(())
    }

    pub(crate) fn observe(self, response: &reqwest::Response) -> Result<(), String> {
        let status = response.status().as_u16();
        let header = response.headers().get(RETRY_AFTER).and_then(|h| h.to_str().ok());
        let millis = response
            .headers()
            .get("retry-after-ms")
            .and_then(|h| h.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());
        if status != 429 && !(status == 503 && (header.is_some() || millis.is_some())) {
            return Ok(());
        }
        let wait = delay_seconds(header, millis, SystemTime::now());
        let now = Instant::now();
        let delay = Delay { status, until: now + Duration::from_secs(wait) };
        let mut pauses = PAUSES.lock().unwrap();
        pauses.retain(|_, d| d.until > now);
        if pauses.len() >= MAX_SCOPES && !pauses.contains_key(&self) {
            return Err(self.hint(delay, now));
        }
        let saved = pauses.entry(self).or_insert(delay);
        if delay.until > saved.until {
            *saved = delay;
        }
        Err(self.hint(*saved, now))
    }

    fn hint(self, delay: Delay, now: Instant) -> String {
        let seconds = delay.until.saturating_duration_since(now).as_millis().div_ceil(1000).max(1);
        let usage = if self.plan { " Check https://chatgpt.com/settings/usage." } else { "" };
        format!(
            "Provider returned HTTP {}. Wait {seconds}s before trying again. No automatic retry.{usage}",
            delay.status
        )
    }
}

fn delay_seconds(header: Option<&str>, millis: Option<u64>, now: SystemTime) -> u64 {
    let precise = millis.map(|ms| ms.div_ceil(1000).clamp(1, 86_400));
    match (header, precise) {
        (None, Some(delay)) => delay,
        _ => seconds(header, now).max(precise.unwrap_or_default()),
    }
}

fn seconds(header: Option<&str>, now: SystemTime) -> u64 {
    let Some(value) = header.map(str::trim) else { return DEFAULT_WAIT };
    let wait = if value.bytes().all(|b| b.is_ascii_digit()) {
        value.parse().unwrap_or(DEFAULT_WAIT)
    } else {
        httpdate::parse_http_date(value)
            .ok()
            .and_then(|time| time.duration_since(now).ok())
            .map(|d| d.as_millis().div_ceil(1000) as u64)
            .unwrap_or(DEFAULT_WAIT)
    };
    // Bound untrusted header values. Never retry automatically when a pause expires.
    wait.clamp(1, 86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_and_http_date_delays_are_bounded_and_rounded_up() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_millis(501);
        assert_eq!(seconds(Some("Thu, 01 Jan 1970 00:00:05 GMT"), now), 5);
        assert_eq!(seconds(Some(" 17 "), now), 17);
        assert_eq!(seconds(Some("0"), now), 1);
        assert_eq!(seconds(Some("999999999"), now), 86400);
        assert_eq!(seconds(Some("not a date"), now), DEFAULT_WAIT);
        assert_eq!(seconds(None, now), DEFAULT_WAIT);
        assert_eq!(delay_seconds(None, Some(1001), now), 2);
        assert_eq!(delay_seconds(Some("43"), Some(22001), now), 43);
        assert_eq!(delay_seconds(Some("7"), Some(22001), now), 23);
    }
}
