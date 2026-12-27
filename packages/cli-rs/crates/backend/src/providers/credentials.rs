//! This store is distinct from the legacy SQLite store. Only authenticated
//! credential endpoints expose key values (needed by `auth export`).
use std::fs;
use std::io::{self, Read};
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
        const PRIVATE: &str =
            "Refusing an insecure AgentXCode credentials file. Use private permissions and remove links.";
        const LIMIT: u64 = 8 * 1024 * 1024;
        let check = |meta: &fs::Metadata| -> Result<(), String> {
            if !meta.is_file() || meta.len() > LIMIT {
                return Err(PRIVATE.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.mode() & 0o077 != 0 || meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw() {
                    return Err(PRIVATE.into());
                }
            }
            #[cfg(windows)]
            if std::os::windows::fs::MetadataExt::file_attributes(meta) & 0x400 != 0 {
                return Err(PRIVATE.into());
            }
            Ok(())
        };
        match self.file.symlink_metadata() {
            Ok(metadata) => check(&metadata)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(PRIVATE.into()),
        }
        // Enforce the no-link rule during the open as well as on the
        // resulting handle. Never wait on a pipe in place of this file.
        let mut opts = fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use rustix::fs::OFlags;
            std::os::unix::fs::OpenOptionsExt::custom_flags(
                &mut opts,
                (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32,
            );
        }
        #[cfg(windows)]
        {
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            std::os::windows::fs::OpenOptionsExt::custom_flags(&mut opts, FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = opts.open(&self.file).map_err(|_| PRIVATE)?;
        check(&file.metadata().map_err(|_| PRIVATE)?)?;
        let mut bytes = Vec::new();
        file.take(LIMIT + 1).read_to_end(&mut bytes).map_err(|_| PRIVATE)?;
        if bytes.len() as u64 > LIMIT {
            return Err(PRIVATE.into());
        }
        serde_json::from_slice(&bytes).map_err(|_| "Invalid AgentXCode credentials file".into())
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
        if bytes.len() > 8 * 1024 * 1024 {
            return Err("AgentXCode credentials file is full".into());
        }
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
