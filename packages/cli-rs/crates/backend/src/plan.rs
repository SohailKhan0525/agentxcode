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

pub async fn refresh(data: &Path) -> Result<(), String> {
    let _guard = REFRESH.lock().await;
    let registration = chatgpt::registration(data).ok_or(FAILURE)?;
    let token = chatgpt::access_token(data).await?;
    let mut response = crate::client()?
        .get(format!("{API}/models"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| FAILURE)?;
    if !response.status().is_success() {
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
    if chatgpt::registration(data).as_ref() != Some(&registration) || !chatgpt::connected(data) {
        return Err("ChatGPT account changed. Reopen /models.".into());
    }
    write_private(&data.join(CACHE), &json!({"registration":registration,"models":models}))
        .map_err(|_| "Cannot save ChatGPT model names".to_owned())
}

/// Keep the last successful listing offline. Filter against the registration
/// and reconstruct the options, so even an edited cache cannot redirect auth.
pub fn options(data: &Path) -> Option<Value> {
    if !chatgpt::connected(data) {
        return None;
    }
    let registration = chatgpt::registration(data)?;
    let path = data.join(CACHE);
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(LIMIT as u64).read_to_end(&mut bytes).ok()?;
    let list: Value = serde_json::from_slice(&bytes).ok()?;
    if list["registration"] != registration {
        return None;
    }
    let mut models = json!({});
    for (slug, row) in list["models"].as_object()?.iter().take(256) {
        let name = row["name"].as_str()?;
        models[slug] = json!({"name":name,"limit":{"context":row["limit"]["context"].as_u64()}});
    }
    Some(json!({"settings":{"baseURL":API},"package":"@opencode/ai/providers/openai/responses","models":models}))
}

pub async fn refresh_if_needed(data: &Path) {
    if chatgpt::connected(data)
        && (options(data).is_none()
            || fs::symlink_metadata(data.join(CACHE))
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.elapsed().ok())
                .is_none_or(|age| age > Duration::from_secs(600)))
    {
        // Listing for other connected providers must keep working during an outage.
        let _ = refresh(data).await;
    }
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
}
