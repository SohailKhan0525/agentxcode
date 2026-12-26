//! This store is distinct from the legacy SQLite store. Only authenticated
//! credential endpoints expose key values (needed by `auth export`).
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use opencode_local::{id, lock};
use opencode_util::busy;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize)]
pub(super) struct Account {
    pub id: String,
    #[serde(rename = "integrationID")]
    pub provider: String,
    pub label: String,
    pub active: bool,
    value: Key,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Key {
    Key { key: String },
}

impl Account {
    pub fn key(&self) -> &str {
        let Key::Key { key } = &self.value;
        key
    }

    pub fn public(&self) -> Value {
        json!({"type":"credential", "method":"key", "id":self.id, "label":self.label})
    }
}

pub(super) struct Store {
    file: PathBuf,
}

impl Store {
    pub fn new(data: &Path) -> Self {
        Self { file: data.join("native-credentials.json") }
    }

    pub fn read(&self) -> Result<Vec<Account>, String> {
        if self.file.is_symlink() {
            return Err("Refusing to use a linked credentials file".into());
        }
        match fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "Invalid AgentXCode credentials file".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("Cannot open AgentXCode credentials file ({})", e.kind())),
        }
    }

    fn change(&self, f: impl FnOnce(&mut Vec<Account>) -> Result<Value, String>) -> Result<Value, String> {
        let dir = self.file.parent().expect("credential directory");
        let lock_opts = lock::Options { timeout: Duration::from_secs(3), ..lock::Options::default() };
        let _lock = lock::acquire(&dir.join("locks"), "native-credentials", &lock_opts)
            .map_err(|_| "Cannot lock credentials file")?;
        let mut accounts = self.read()?;
        let reply = f(&mut accounts)?;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let temp = dir.join(format!(".credentials-{}.tmp", id::v4()));
        let bytes = serde_json::to_vec(&accounts).map_err(|_| "Cannot encode credentials")?;
        busy::replace(&self.file, &temp, &opts, &bytes).map_err(|_| "Cannot save credentials")?;
        Ok(reply)
    }

    pub fn add(&self, provider: &str, body: &Value, import: bool) -> Result<Value, String> {
        let key = if import {
            if body["value"]["type"] != "key" {
                return Err("Only API key credentials can be imported into the native service".into());
            }
            &body["value"]["key"]
        } else {
            &body["key"]
        };
        let key = key
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.len() <= 16384 && !v.chars().any(char::is_control))
            .ok_or("Invalid API key")?;
        let label = checked_label(body["label"].as_str().unwrap_or("API key"))?;
        let id = if import { body["id"].as_str() } else { None }
            .map(str::to_owned)
            .unwrap_or_else(|| format!("cred_{}", id::v4()));
        if id == crate::plan::CREDENTIAL
            || id.is_empty()
            || id.len() > 255
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        {
            return Err("Invalid credential ID".into());
        }
        self.change(|accounts| {
            if accounts.iter().any(|item| item.id == id) {
                return Err("Credential ID already exists".into());
            }
            let active = !import || body["activate"].as_bool().unwrap_or(true);
            if active {
                for item in accounts.iter_mut().filter(|item| item.provider == provider) {
                    item.active = false;
                }
            }
            let item = Account { id, provider: provider.into(), label, active, value: Key::Key { key: key.into() } };
            let reply = if import { json!({"data":item}) } else { Value::Null };
            accounts.push(item);
            Ok(reply)
        })
    }

    pub fn update(&self, id: &str, method: &str, body: &Value) -> Result<Value, String> {
        self.change(|accounts| {
            let pos = accounts.iter().position(|item| item.id == id).ok_or("Unknown credential")?;
            match method {
                "PATCH" => accounts[pos].label = checked_label(body["label"].as_str().unwrap_or_default())?,
                "DELETE" => {
                    let item = accounts.remove(pos);
                    if item.active
                        && let Some(next) = accounts.iter_mut().rev().find(|x| x.provider == item.provider)
                    {
                        next.active = true;
                    }
                }
                "activate" => {
                    let provider = accounts[pos].provider.clone();
                    for item in accounts.iter_mut().filter(|item| item.provider == provider) {
                        item.active = item.id == id;
                    }
                }
                _ => return Err("Unknown credential action".into()),
            }
            Ok(Value::Null)
        })
    }
}

fn checked_label(value: &str) -> Result<String, String> {
    if value.trim().is_empty() || value.len() > 255 || value.chars().any(char::is_control) {
        return Err("Invalid credential label".into());
    }
    Ok(value.trim().into())
}
