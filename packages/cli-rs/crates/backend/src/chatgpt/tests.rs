use super::*;
use opencode_util::temp::tempdir;
use serde_json::json;
use std::fs;

const CALLBACK: &str = "http://127.0.0.1:13457/auth/callback";
const ISSUED: &str = "oaiapp_example";

fn params(attempt: &Attempt) -> HashMap<String, String> {
    let url = attempt.url.parse::<Url>().unwrap();
    assert_eq!(url.origin().ascii_serialization(), ISSUER);
    assert_eq!(url.path(), "/api/accounts/authorize");
    url.query_pairs().into_owned().collect()
}

fn grant() -> Grant {
    serde_json::from_value(json!({
        "access_token":"fixture-access", "token_type":"Bearer", "expires_in":3600,
        "id_token":"fixture-identity", "scope": SCOPES
    }))
    .unwrap()
}

fn install(data: &Path, session: Session) {
    let mut guard = Guard::begin(data).unwrap();
    guard.profile.account = Some(Account {
        client_id: ISSUED.into(),
        subject: "sub".into(),
        email: Some("user@example.org".into()),
        session: Some(session),
    });
    guard.save().unwrap();
}

#[test]
fn dynamic_registration_keeps_only_host_state_and_uses_fresh_pkce() {
    let home = tempdir().unwrap();
    assert!(!connected(home.path()));
    assert!(!home.path().join("chatgpt").exists());
    let first = begin(home.path(), CALLBACK).unwrap();
    let p = params(&first);
    let next = params(&begin(home.path(), "http://127.0.0.1:10123/auth/callback").unwrap());
    assert_eq!(p["client_id"], DYNAMIC);
    assert_eq!(p["agent_name_hint"], "AGENTX CODE");
    assert_eq!(p["redirect_uri"], CALLBACK);
    assert_eq!(p["resource"], RESOURCE);
    assert_eq!(p["scope"], SCOPES);
    assert_eq!(p["code_challenge_method"], "S256");
    assert_eq!(p["code_challenge"], B64.encode(sha256(&first.verifier)));
    assert!(!first.url.contains(&first.verifier));
    assert!(p["ext_agent_host_id"].starts_with("urn:uuid:"));
    assert_eq!(p["ext_agent_host_id"], next["ext_agent_host_id"]);
    let saved = fs::read_to_string(home.path().join("chatgpt/account.json")).unwrap();
    for item in ["code_challenge", "state", "nonce"] {
        assert_ne!(p[item], next[item]);
        assert!(!saved.contains(&p[item]));
    }
    for bad in [
        "http://localhost:1515/auth/callback",
        "https://127.0.0.1:1/auth/callback",
        "http://127.0.0.1:1337/callback",
        "http://127.0.0.1:1337/auth/callback?other=1",
        "http://127.0.0.1@other.test:1234/auth/callback",
    ] {
        assert!(begin(home.path(), bad).is_err());
    }
}

#[tokio::test]
async fn callback_rejects_missing_or_swapped_identifiers_before_any_network_call() {
    let root = tempdir().unwrap();
    let mut attempt = begin(root.path(), CALLBACK).unwrap();
    let mut q = HashMap::from([("code".into(), "sample".into()), ("state".into(), attempt.state.clone())]);
    assert!(attempt.callback(&q).is_err());
    q.insert("client_id".into(), DYNAMIC.into());
    assert!(attempt.callback(&q).is_err());
    q.insert("client_id".into(), ISSUED.into());
    assert_eq!(attempt.callback(&q).unwrap().1, ISSUED);
    for (key, value) in [("state", "invalid"), ("iss", "https://example.org"), ("error", "access_denied")] {
        let mut bad = q.clone();
        bad.insert(key.into(), value.into());
        assert!(attempt.callback(&bad).is_err());
    }
    attempt.client_id = Some("other_client".into());
    assert!(attempt.callback(&q).is_err());
    attempt.client_id = None;
    install(root.path(), grant().session(None, now()).unwrap());
    assert_eq!(complete(root.path(), attempt, &q).await.unwrap_err(), CHANGED);
}

#[tokio::test]
async fn sign_out_scrubs_tokens_and_retains_registration_without_leaking_url_hints() {
    let root = tempdir().unwrap();
    let data = root.path();
    install(data, grant().session(None, now()).unwrap());
    assert_eq!(access_token(data).await.unwrap(), "fixture-access");
    assert!(connected(data));
    assert!(begin_new(data, CALLBACK).is_err());
    let attempt = begin(data, CALLBACK).unwrap();
    let p = params(&attempt);
    assert_eq!(p["client_id"], ISSUED);
    for hint in ["id_token_hint", "agent_name_hint", "login_hint", "prompt"] {
        assert!(!p.contains_key(hint));
    }
    assert!(!attempt.url.contains("fixture"));
    let q = HashMap::from([("state".into(), attempt.state.clone()), ("code".into(), "test".into())]);
    assert_eq!(attempt.callback(&q).unwrap().1, ISSUED);
    logout(data).await.unwrap();
    assert!(!connected(data));
    assert_eq!(registration(data).as_deref(), Some(ISSUED));
    assert!(!fs::read_to_string(data.join("chatgpt/account.json")).unwrap().contains("fixture"));
    assert_eq!(params(&begin(data, CALLBACK).unwrap())["client_id"], ISSUED);
    assert_eq!(params(&begin_new(data, CALLBACK).unwrap())["client_id"], DYNAMIC);
}

#[tokio::test]
async fn identity_alone_never_enables_inference() {
    let root = tempdir().unwrap();
    let mut identity = grant();
    identity.scope = Some("openid email chatgpt.tokens.use.direct.other".into());
    install(root.path(), identity.session(None, now()).unwrap());
    assert!(!connected(root.path()));
    assert_eq!(access_token(root.path()).await.unwrap_err(), NO_PLAN);
    assert_eq!(params(&begin(root.path(), CALLBACK).unwrap())["prompt"], "consent");
}

#[test]
fn refresh_rotates_tokens_and_honors_reduced_permission() {
    let previous = grant().session(None, 12).unwrap();
    let mut refresh = grant();
    refresh.id_token = None;
    refresh.scope = None;
    refresh.refresh_token = Some("replacement".into());
    refresh.access_token = "new-access".into();
    let session = refresh.session(Some(&previous), 3600).unwrap();
    assert_eq!(session.id_token, previous.id_token);
    assert_eq!(session.access_token, "new-access");
    assert_eq!(session.refresh_token.as_deref(), Some("replacement"));
    assert!(session.granted());
    assert_eq!(session.expires_at, 7200);
    let mut reduced = grant();
    reduced.scope = Some("openid".into());
    assert!(!reduced.session(Some(&session), 7200).unwrap().granted());
}

#[cfg(unix)]
#[test]
fn private_store_rejects_links_and_other_readers() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempdir().unwrap();
    let data = root.path();
    let dir = data.join("chatgpt");
    let file = dir.join("account.json");
    let foreign = data.join("foreign");
    fs::create_dir(&foreign).unwrap();
    symlink(&foreign, &dir).unwrap();
    assert!(begin(data, CALLBACK).is_err());
    fs::remove_file(&dir).unwrap();
    let guard = Guard::begin(data).unwrap();
    assert!(Guard::begin(data).is_err());
    drop(guard);
    assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let copy = foreign.join("other.json");
    fs::hard_link(&file, &copy).unwrap();
    assert!(Guard::begin(data).is_err());
    fs::remove_file(&file).unwrap();
    symlink(&copy, &file).unwrap();
    assert!(Guard::begin(data).is_err());
}

#[test]
fn verifies_rs256_before_trusting_identity_claims() {
    // Synthetic test-only signature. The disposable key used to sign the
    // fixture has been discarded. The modulus here is public.
    let keys = serde_json::from_value(json!({"keys":[
        {"kid":"example","alg":"RS256","kty":"RSA","use":"sig","n":"xEEnTG1Bnen31lbLk59PMpDZbs0edBLxb-6f636GzWu3d1WRDynVMLM4UU_qcUM6hzAQ9cpmCuQgXmi5VdSzvW8mBtKD0JbNgM-05tl631ZXPzLe8zuazym5I85kVZj2r1P2P7EmU-or1fHxGFcrY0dlrIgtH-jk43Wt2t1f7Z6iABjuwMFLZcc5DSke70dbSGofdDS__jUtUqF1_qOyOVVMwLxcdSQCA25hgWxVc-JiHC1X6ssq0h536V2fOp520g9Clf32LXn8_HI6bP0wcFkbO61LT95rVGhlQ8IKXbwvyMU6H-mvRZ_QR5P90nzWaIlwhlk-xJ8_7asK9l5U6w","e":"AQAB"}
    ]})).unwrap();
    let token = "eyJraWQiOiJleGFtcGxlIiwiYWxnIjoiUlMyNTYifQ.eyJzdWIiOiJleGFtcGxlIiwiZW1haWwiOiJ1bnZlcmlmaWVkQGV4YW1wbGUub3JnIiwiZW1haWxfdmVyaWZpZWQiOmZhbHNlLCJhdWQiOlsib2FpYXBwX2V4YW1wbGUiXSwibm9uY2UiOiJ0ZXN0IiwiaXNzIjoiaHR0cHM6Ly9hdXRoLm9wZW5haS5jb20iLCJpYXQiOjEwMCwiZXhwIjoyMDAsImF0X2hhc2giOiJyeXZiNGFxYmJzSGlyZUhXbFBRZnh3In0.GIrPeT6ZS0Rs1qeb8lMu5Y6vsJYiw6UEsMZNWoPyFIwAAOmqZfrUmpF85J7akrOMC33cyg3mGHJ-maRMMFXhJrD_XvHZKIcswk8WIMRKpEwOqdYzxQ8BGWV8MqMaNJF4rOKxNZdR_YBkBzdC2lSWqKNuw5nq3500W9DdyHVM-9rI0w_9JVNrr2YFCQvZbGtRRN2Vx35fGqI8dIyoSk5f7ikwfpSX2afFOj5agC7ULMfZUEvZRckCSFOST5TfGBJjHvsWf7nktbitdbCTcRchZrCcVuuRKVOE5T3BfsyfumdqB6lexs7h9TjWVyZ0hi-5uYPlWB5b63xVA-ognARPBw";
    let check = |token: &str, id: &str, nonce: &str, access: &str, now: u64| {
        id_token::verify(token, &keys, id, nonce, access, now)
    };
    let (sub, email) = check(token, ISSUED, "test", "sample", 150).unwrap();
    assert_eq!(sub, "example");
    assert_eq!(email, None);
    assert!(check(token, "wrong", "test", "sample", 150).is_err());
    assert!(check(token, ISSUED, "wrong", "sample", 150).is_err());
    assert!(check(token, ISSUED, "test", "wrong", 150).is_err());
    assert!(check(token, ISSUED, "test", "sample", 200).is_err());
    assert!(check(token, ISSUED, "test", "sample", 50).is_err());
    let mut tampered = token.to_string();
    tampered.replace_range(token.rfind('.').unwrap() + 1.., "AA");
    assert!(check(&tampered, ISSUED, "test", "sample", 150).is_err());
}
