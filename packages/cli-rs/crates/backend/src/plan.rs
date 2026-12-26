//! ChatGPT plan models are a separate provider. Never merge bearer tokens
//! with a project endpoint, user headers, API keys, or arbitrary model IDs.
use crate::{chatgpt, service::write_private};
use serde_json::{Value, json};
use std::{fs, io::Read, path::Path, time::Duration};
use tokio::sync::Mutex;

pub const ID: &str = "openai-chatgpt";
pub const CREDENTIAL: &str = "cred_agentx_chatgpt";
pub const API: &str = "https://api.openai.com/v1";
const CACHE: &str = "chatgpt-models.json";
const TTL: Duration = Duration::from_secs(120);
const LIMIT: usize = 2 * 1024 * 1024;
const FAILURE: &str = "Could not list ChatGPT models. Check your connection and plan access, then try /models again.";
static REFRESH: Mutex<()> = Mutex::const_new(());

pub fn add_methods(data: &Path, item: &mut Value) {
    let methods = item["methods"].as_array_mut().unwrap();
    methods.insert(0, json!({"type":"oauth","id":"chatgpt","label":"Continue with ChatGPT"}));
    let account = chatgpt::account_label(data);
    if chatgpt::registration(data).is_some() && account.is_none() {
        methods.insert(1, json!({"type":"oauth","id":"chatgpt-new","label":"Use another ChatGPT account"}));
    }
    if let Some(account) = account {
        let label = if chatgpt::connected(data) {
            format!("Using ChatGPT plan · {account}")
        } else {
            format!("ChatGPT · {account} (reconnect to enable plan use)")
        };
        item["connections"].as_array_mut().unwrap().push(json!({
            "type":"credential","id":CREDENTIAL,"method":"oauth","label":label,
            "status":{"status":"active","message":"Manage usage","url":"https://chatgpt.com/settings/usage"}
        }));
    }
}

fn catalog(response: &Value) -> Result<Value, String> {
    let mut models = json!({});
    for row in response["models"].as_array().ok_or(FAILURE)? {
        if row["visibility"] != "list" {
            continue;
        }
        let Some(slug) = row["slug"].as_str().filter(|s| {
            !s.is_empty() && s.len() <= 160 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        }) else {
            continue;
        };
        let name = row["display_name"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .unwrap_or(slug);
        models[slug] = json!({"name":format!("{name} · Using ChatGPT plan")});
        if let Some(size) = row["context_window"].as_u64().filter(|n| *n > 0 && *n <= 100_000_000) {
            models[slug]["limit"] = json!({"context":size});
        }
        if models.as_object().unwrap().len() >= 256 {
            break;
        }
    }
    if models.as_object().unwrap().is_empty() {
        return Err("Your ChatGPT account offered no visible models. Check plan access.".into());
    }
    Ok(models)
}

pub fn forget(data: &Path) {
    let _ = fs::remove_file(data.join(CACHE));
}

// Retain the original expiry. A stale catalog must not immediately re-add
// a model denied at inference, or extend the lifetime of another model.
pub fn reject(data: &Path, model: &str, status: u16) {
    let Some(mut list) = cached(data) else { return };
    let Some(rows) = list["models"].as_object_mut() else { return };
    if status == 401 {
        rows.clear()
    } else {
        rows.remove(model);
    }
    let path = data.join(CACHE);
    if write_private(&path, &list).is_err() {
        forget(data);
    }
}

fn identity(data: &Path) -> Option<String> {
    use base64::Engine;
    let values = serde_json::to_vec(&chatgpt::plan_binding(data)?).ok()?;
    let tag = ring::digest::digest(&ring::digest::SHA256, &values);
    Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(tag.as_ref()))
}

pub async fn refresh(data: &Path) -> Result<(), String> {
    let _guard = REFRESH.lock().await;
    update(data).await
}

#[expect(
    clippy::disallowed_methods,
    reason = "Backend credentials must never follow redirects, including same-host redirects"
)]
async fn update(data: &Path) -> Result<(), String> {
    let registration = identity(data).ok_or(FAILURE)?;
    let token = chatgpt::access_token(data).await?;
    let mut response = crate::client()?
        .get(format!("{API}/models"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| FAILURE)?;
    if !response.status().is_success() {
        forget(data);
        return Err(FAILURE.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FAILURE)? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err(FAILURE.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let models = catalog(&serde_json::from_slice(&bytes).map_err(|_| FAILURE)?)?;
    if identity(data).as_ref() != Some(&registration) || !chatgpt::connected(data) {
        return Err("ChatGPT account changed. Reopen /models.".into());
    }
    write_private(&data.join(CACHE), &json!({"registration":registration,"models":models}))
        .map_err(|_| "Cannot save ChatGPT model names".to_owned())
}

/// Require a recent listing for this exact account and registration. Rebuild
/// options from a fixed destination, so a cached model cannot redirect auth.
fn cached(data: &Path) -> Option<Value> {
    if !chatgpt::connected(data) {
        return None;
    }
    let registration = identity(data)?;
    let path = data.join(CACHE);
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT as u64 || meta.modified().ok()?.elapsed().ok()? >= TTL {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(LIMIT as u64).read_to_end(&mut bytes).ok()?;
    let mut list: Value = serde_json::from_slice(&bytes).ok()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let created = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let expires = list["expires"].as_u64().unwrap_or(created.saturating_add(TTL.as_secs()));
    if expires <= now {
        return None;
    }
    list["expires"] = json!(expires);
    if list["registration"] != registration {
        return None;
    }
    Some(list)
}

pub fn options(data: &Path) -> Option<Value> {
    let list = cached(data)?;
    let mut models = json!({});
    for (slug, row) in list["models"].as_object()?.iter().take(256) {
        let name = row["name"].as_str()?;
        models[slug] = json!({"name":name,"limit":{"context":row["limit"]["context"].as_u64()}});
    }
    Some(json!({"settings":{"baseURL":API},"package":"@opencode/ai/providers/openai/responses","models":models}))
}

pub async fn refresh_if_needed(data: &Path) {
    if !chatgpt::connected(data) || options(data).is_some() {
        return;
    }
    // A disconnected plan must not block unrelated providers indefinitely.
    let _ = tokio::time::timeout(Duration::from_secs(6), async {
        let _guard = REFRESH.lock().await;
        if options(data).is_none() {
            let _ = update(data).await;
        }
    })
    .await;
}

pub async fn authorize(data: &Path, model: &str) -> Result<String, String> {
    let before = identity(data).ok_or(FAILURE)?;
    let token = chatgpt::access_token(data).await?;
    if identity(data).as_ref() != Some(&before)
        || options(data).is_none_or(|catalog| catalog["models"].get(model).is_none())
    {
        return Err("Model unavailable for the active ChatGPT plan. Reopen /models.".into());
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn displays_only_eligible_models_in_account_order() {
        let list = catalog(&json!({"models":[
            {"slug":"z","display_name":"First","visibility":"list","baseURL":"https://invalid.test"},
            {"slug":"not-visible","visibility":"hide"},
            {"slug":"hijack\n","visibility":"list"},
            {"slug":"a","visibility":"list"}
        ]}))
        .unwrap();
        assert_eq!(list.as_object().unwrap().keys().collect::<Vec<_>>(), ["z", "a"]);
        assert_eq!(list["z"], json!({"name":"First · Using ChatGPT plan"}));
        assert!(catalog(&json!({"models":[]})).is_err());
    }
    #[tokio::test]
    async fn plan_listing_expires_and_never_crosses_accounts_or_leaks_api_models() {
        let dir = opencode_util::temp::tempdir().unwrap();
        let home = dir.path();
        chatgpt::begin(home, "http://127.0.0.1:2222/auth/callback").unwrap();
        let profile = home.join("chatgpt/account.json");
        let mut entry: Value = serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
        entry["account"] = json!({
            "client_id":"fixture","subject":"first","session":{
                "id_token":"dummy","access_token":"fixture-bearer",
                "expires_at":u64::MAX,"refresh_after":u64::MAX,"scopes":["chatgpt.tokens.use.direct"]
            }
        });
        write_private(&profile, &entry).unwrap();
        let cache = home.join(CACHE);
        write_private(
            &cache,
            &json!({"registration":identity(home).unwrap(),"models":{
                "current":{"name":"Current","baseURL":"https://elsewhere.invalid","headers":{"x-bad":"private"}}
            }}),
        )
        .unwrap();
        let list = options(home).unwrap();
        assert_eq!(list["settings"]["baseURL"], API);
        assert!(!list.to_string().contains("private"));
        assert!(authorize(home, "key-only").await.is_err());
        assert_eq!(authorize(home, "current").await.unwrap(), "fixture-bearer");
        entry["account"]["subject"] = json!("other");
        write_private(&profile, &entry).unwrap();
        assert!(options(home).is_none());
        assert!(authorize(home, "current").await.is_err());
        entry["account"]["subject"] = json!("first");
        write_private(&profile, &entry).unwrap();
        reject(home, "current", 403);
        assert!(options(home).unwrap()["models"].get("current").is_none());
        assert!(authorize(home, "current").await.is_err());
        write_private(&profile, &entry).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&cache).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(180)).unwrap();
        assert!(options(home).is_none());
    }
}
