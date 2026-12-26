//! Fixed production endpoints from the issuer's OpenID discovery document.
//! No URL, redirect, or credential from project configuration is consulted.
use super::{BAD_TOKEN, Grant, Result, id_token::KeySet};
use reqwest::{RequestBuilder, StatusCode};
use std::time::Duration;

const KEYS: &str = "https://auth.openai.com/.well-known/jwks.json";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const REVOKE: &str = "https://auth.openai.com/api/accounts/oauth/revoke";
const OFFLINE: &str = "Cannot reach ChatGPT authorization. Check the connection and try again.";
const MAX_BODY: usize = 256 * 1024;

fn form(url: &str, fields: &[(&str, &str)]) -> Result<RequestBuilder> {
    let encoded = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields.iter().copied()).finish();
    Ok(crate::client()
        .map_err(|_| OFFLINE)?
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(encoded))
}

#[expect(
    clippy::disallowed_methods,
    reason = "Backend credentials must never follow redirects, including same-host redirects"
)]
async fn send(request: RequestBuilder) -> Result<(StatusCode, Vec<u8>)> {
    let mut response = request.timeout(Duration::from_secs(12)).send().await.map_err(|_| OFFLINE)?;
    let status = response.status();
    let mut body = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| OFFLINE)? {
        if bytes.len() > MAX_BODY - body.len() {
            return Err(BAD_TOKEN.into());
        }
        body.extend_from_slice(&bytes);
    }
    Ok((status, body))
}

pub(super) async fn keys() -> Result<KeySet> {
    let (status, body) = send(crate::client().map_err(|_| OFFLINE)?.get(KEYS)).await?;
    if status != StatusCode::OK {
        return Err(format!("Cannot retrieve OpenAI signing keys (HTTP {}).", status.as_u16()));
    }
    serde_json::from_slice(&body).map_err(|_| "Invalid OpenAI signing key response.".into())
}

// None means a terminal grant failure. Network and service errors must not
// discard an otherwise renewable account.
pub(super) async fn exchange(fields: &[(&str, &str)]) -> Result<Option<Grant>> {
    let (status, body) = send(form(TOKEN, fields)?).await?;
    parse(status, &body)
}

fn parse(status: StatusCode, body: &[u8]) -> Result<Option<Grant>> {
    if status == StatusCode::OK {
        return serde_json::from_slice(body).map(Some).map_err(|_| BAD_TOKEN.into());
    }
    if matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        && let Ok(error) = serde_json::from_slice::<serde_json::Value>(body)
    {
        let code =
            error["error"].as_str().or_else(|| error["error"]["code"].as_str()).or_else(|| error["code"].as_str());
        match code {
            Some(
                "invalid_grant"
                | "invalid_refresh_token"
                | "token_expired"
                | "refresh_token_expired"
                | "refresh_token_invalidated"
                | "refresh_token_reused",
            ) => return Ok(None),
            Some("invalid_client") => {
                return Err("ChatGPT rejected the saved registration. Sign out and register again.".into());
            }
            _ => {}
        }
    }
    Err(format!("ChatGPT authorization failed (HTTP {}). Try again later.", status.as_u16()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "Backend credentials must never follow redirects, including same-host redirects"
)]
pub(super) async fn revoke(client_id: &str, refresh: &str) -> bool {
    for delay in [0, 300, 900] {
        if delay != 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let Ok(request) =
            form(REVOKE, &[("token", refresh), ("token_type_hint", "refresh_token"), ("client_id", client_id)])
        else {
            return false;
        };
        if let Ok(response) = request.timeout(Duration::from_secs(5)).send().await
            && !response.status().is_server_error()
        {
            return response.status() == StatusCode::OK;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_client_uses_form_body_and_never_follows_user_input_as_an_endpoint() {
        let request = form(TOKEN, &[("code", "a&b +="), ("client_id", "issued")]).unwrap().build().unwrap();
        assert_eq!(request.url().as_str(), TOKEN);
        assert_eq!(request.body().unwrap().as_bytes().unwrap(), b"code=a%26b+%2B%3D&client_id=issued");
        assert!(!request.headers().contains_key("authorization"));
    }

    #[test]
    fn only_terminal_errors_invalidate_credentials() {
        let error = br#"{"error":{"code":"refresh_token_reused","message":"do-not-print"}}"#;
        assert!(matches!(parse(StatusCode::BAD_REQUEST, error), Ok(None)));
        for code in [StatusCode::TOO_MANY_REQUESTS, StatusCode::BAD_GATEWAY, StatusCode::FOUND] {
            assert!(!parse(code, error).err().unwrap().contains("do-not-print"));
        }
        assert!(parse(StatusCode::BAD_REQUEST, br#"{"error":"invalid_client"}"#).is_err());
    }
}
