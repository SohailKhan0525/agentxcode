//! Local plaintext state. Serialize concurrent updates and replace complete files.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

const CAP: u64 = 1024 * 1024;
const MAX_TURNS: usize = 16;
const MAX_BYTES: usize = 128 * 1024;

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Turn {
    pub question: String,
    pub answer: String,
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Task {
    pub text: String,
    pub done: bool,
}

#[derive(Clone, Serialize, Deserialize, Default, Debug, PartialEq)]
pub struct Conversation {
    pub turns: Vec<Turn>,
    pub tasks: Vec<Task>,
}

impl Conversation {
    pub fn bytes(&self) -> usize {
        self.turns
            .iter()
            .map(|t| t.question.len() + t.answer.len())
            .sum()
    }
    pub fn push(&mut self, turn: Turn) {
        self.turns.push(turn);
        while self.turns.len() > MAX_TURNS || self.bytes() > MAX_BYTES {
            self.turns.remove(0);
        }
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            self.turns.len() <= MAX_TURNS
                && self.bytes() <= MAX_BYTES
                && self.tasks.len() <= 50
                && self.tasks.iter().all(|t| t.text.chars().count() <= 200),
            "Invalid checkpoint"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Note {
    text: String,
    updated: u64,
}

fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            ensure!(
                m.is_file() && m.len() <= CAP,
                "Expected a regular state file up to 1 MiB"
            );
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn store<T: Default + Serialize + DeserializeOwned>(
    home: &Path,
    name: &str,
    write: bool,
    f: impl FnOnce(&mut T) -> Result<String>,
) -> Result<String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(home)?;
    ensure!(
        fs::symlink_metadata(home)?.is_dir(),
        "Invalid state directory"
    );
    let _guard = if write {
        let path = home.join(".lock");
        regular(&path)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        lock.try_lock()
            .context("State is busy. Retry in a moment")?;
        Some(lock)
    } else {
        None
    };
    let path = home.join(name);
    let mut data = if regular(&path)? {
        let mut buf = Vec::new();
        File::open(&path)?.take(CAP + 1).read_to_end(&mut buf)?;
        ensure!(buf.len() as u64 <= CAP, "State exceeds 1 MiB");
        serde_json::from_slice(&buf).context("Invalid state file")?
    } else {
        T::default()
    };
    let message = f(&mut data)?;
    if write {
        let bytes = serde_json::to_vec(&data)?;
        ensure!(
            bytes.len() as u64 <= CAP,
            "Local data limit (1 MiB) exceeded"
        );
        let mut tmp = NamedTempFile::new_in(home)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
    }
    Ok(message)
}

fn keys<T>(map: &BTreeMap<String, T>) -> String {
    map.keys().cloned().collect::<Vec<_>>().join("\n")
}

pub fn checkpoint(
    home: &Path,
    root: &Path,
    scope: &str,
    cmd: &str,
    name: &str,
    current: &mut Conversation,
) -> Result<String> {
    // Preserve v4 local filenames. Keep remote conversations isolated by
    // endpoint so /resume cannot transfer a local history to a provider.
    let mut hash = Sha256::new();
    hash.update(root.as_os_str().as_encoded_bytes());
    if !scope.is_empty() {
        hash.update([0]);
        hash.update(scope.as_bytes());
    }
    let file = format!("sessions-{:x}.json", hash.finalize());
    store(
        home,
        &file,
        matches!(cmd, "save" | "delete"),
        |all: &mut BTreeMap<String, Conversation>| {
            if cmd == "sessions" {
                return Ok(if all.is_empty() {
                    "No checkpoints".into()
                } else {
                    keys(all)
                });
            }
            ensure!(
                (1..=40).contains(&name.len())
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                "Use a short name with letters, digits, - or _"
            );
            match cmd {
                "save" => {
                    current.validate()?;
                    all.insert(name.to_owned(), current.clone());
                    Ok(format!("Saved {name} locally"))
                }
                "delete" => {
                    all.remove(name).context("Unknown checkpoint")?;
                    Ok(format!("Deleted {name}"))
                }
                "resume" => {
                    let saved = all.get(name).context("Unknown checkpoint")?;
                    saved.validate()?;
                    *current = saved.clone();
                    Ok(format!("Resumed {name} · {} turns", current.turns.len()))
                }
                _ => bail!("Unknown checkpoint command"),
            }
        },
    )
}

pub fn memory(home: &Path, arg: &str) -> Result<String> {
    let (cmd, rest) = crate::split(arg);
    let (key, value) = crate::split(rest);
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    if matches!(cmd, "set" | "get" | "forget") {
        ensure!(
            (1..=128).contains(&key.len())
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b)),
            "Invalid memory key"
        );
        ensure!(cmd == "set" || value.is_empty(), "Expected one key");
    }
    store(
        home,
        "memory.json",
        matches!(cmd, "set" | "forget" | "clear" | "prune"),
        |notes: &mut BTreeMap<String, Note>| {
            match cmd {
            "list" => Ok(keys(notes)),
            "get" => Ok(notes.get(key).context(MissingKey)?.text.clone()),
            "set" => {
                ensure!((1..=8192).contains(&value.len()), "Supply a value up to 8 KiB");
                ensure!(notes.len()<500 || notes.contains_key(key), "500-record memory limit reached");
                notes.insert(key.into(), Note {text:value.into(), updated:now});
                Ok("Saved locally".into())
            }
            "forget" => {
                notes.remove(key).context(MissingKey)?;
                Ok("Memory entry deleted".into())
            }
            "clear" => {
                ensure!(rest=="--yes","Use memory clear --yes to delete all entries");
                notes.clear();
                Ok("Memory cleared".into())
            }
            "search" => {
                ensure!(!rest.is_empty(),"Search term required");
                let term = rest.to_lowercase();
                Ok(notes.iter().filter(|(k,n)| k.to_lowercase().contains(&term) || n.text.to_lowercase().contains(&term))
                    .map(|(k,_)| k.to_owned()).collect::<Vec<_>>().join("\n"))
            }
            "stats" => Ok(serde_json::json!({"entries":notes.len(),"bytes":serde_json::to_vec(notes)?.len(),"maxRecords":500,"maxBytes":CAP}).to_string()),
            "prune" => {
                let days = if rest.is_empty() {90} else {rest.parse::<u64>()?};
                ensure!((1..=3650).contains(&days), "Prune age must be 1–3650 days");
                let before = notes.len();
                notes.retain(|_,n| n.updated >= now.saturating_sub(days*86400));
                Ok(format!("Pruned {} entries", before - notes.len()))
            }
            _ => bail!("Use memory set|get|list|search|forget|clear|stats|prune"),
        }
        },
    )
}

#[derive(Debug)]
pub struct MissingKey;
impl std::fmt::Display for MissingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Unknown memory key")
    }
}
impl std::error::Error for MissingKey {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn note_limits_and_explicit_clear() {
        let d = tempfile::tempdir().unwrap();
        let run = |s: &str| memory(d.path(), s);
        run("set __proto__ Hi there").unwrap();
        assert!(run("clear").is_err());
        assert!(run(&format!("set big {}", "x".repeat(8193))).is_err());
        assert_eq!(run("search hi").unwrap(), "__proto__");
        assert_eq!(run("get __proto__").unwrap(), "Hi there");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(d.path().join("memory.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        run("clear --yes").unwrap();
        assert!(run("get __proto__").unwrap_err().is::<MissingKey>());
    }
    #[test]
    fn invalid_database_survives_an_attempted_save() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("memory.json");
        fs::write(&f, "broken").unwrap();
        assert!(memory(d.path(), "set a x").is_err());
        assert_eq!(fs::read_to_string(f).unwrap(), "broken");
    }
}
