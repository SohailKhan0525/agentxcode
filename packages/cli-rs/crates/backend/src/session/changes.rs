//! Only the local session file carries the undo journal. Transcript transfers,
//! forks and model requests never receive its before/after images.
use super::{App, Path, PathBuf, Query, Result, Session, Value, data, fs, id, json, now};
use crate::inference::tools::snapshot_target;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_EDITS: usize = 256;
const EXPIRED: &str = "File history has expired for this turn. No files changed.";
const CONFLICT: &str = "A project file has changed independently. Save your work and reconcile it before retrying.";

#[derive(Serialize, Deserialize)]
pub(crate) struct Change {
    root: PathBuf,
    path: String,
    before: Option<String>,
    after: String,
}

impl Change {
    pub(crate) fn new(root: PathBuf, path: String, before: Option<String>, after: String) -> Self {
        Self { root, path, before, after }
    }

    fn bytes(&self) -> usize {
        self.before.as_ref().map_or(0, String::len) + self.after.len()
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct History {
    // Ordinals refer to locally recorded assistant messages. Imported
    // transcript content is never interpreted as file operations.
    edits: VecDeque<(usize, Change)>,
    expired: Option<usize>,
}

impl History {
    pub(super) fn empty(&self) -> bool {
        self.edits.is_empty() && self.expired.is_none()
    }

    pub(super) fn record(&mut self, index: usize, change: Change) {
        self.edits.push_back((index, change));
        let mut bytes = self.edits.iter().map(|(_, c)| c.bytes()).sum::<usize>();
        while self.edits.len() > MAX_EDITS || bytes > MAX_BYTES {
            let (index, old) = self.edits.pop_front().unwrap();
            self.expired = Some(index);
            bytes -= old.bytes();
        }
    }

    pub(super) fn truncate(&mut self, boundary: usize) {
        self.edits.retain(|(i, _)| *i < boundary);
        if self.expired.is_some_and(|i| i >= boundary) {
            self.expired = boundary.checked_sub(1);
        }
    }

    fn range(&self, from: usize, to: usize) -> impl Iterator<Item = &Change> {
        self.edits.iter().filter(move |(i, _)| (from..to).contains(i)).map(|(_, change)| change)
    }

    fn summary(&self, from: usize, to: usize, patches: bool) -> Vec<Value> {
        let mut files = BTreeMap::new();
        for change in self.range(from, to) {
            let entry = files.entry(&change.path).or_insert((change.before.as_deref(), &change.after));
            entry.1 = &change.after;
        }
        let mut budget = if patches { 256 * 1024 } else { 0 };
        files
            .into_iter()
            .filter(|(_, (before, after))| *before != Some(after.as_str()))
            .map(|(path, (before, after))| diff(path, before, after, &mut budget))
            .collect()
    }

    // Construct and check the whole transition before modifying even the first file.
    // Several writes to a path collapse into one replacement only if the chain matches.
    fn plan<'a>(&'a self, dir: &'a Path, old: usize, new: usize) -> Result<Vec<Transition<'a>>> {
        let start = old.min(new);
        if start < old.max(new) && self.expired.is_some_and(|i| i >= start) {
            return Err(EXPIRED.into());
        }
        let mut files = BTreeMap::new();
        for change in self.range(start, old.max(new)) {
            let path = snapshot_target(dir, &change.path)?;
            let entry = files.entry(path).or_insert(Transition {
                dir,
                change,
                before: change.before.as_deref(),
                after: change.before.as_deref(),
            });
            if entry.after != change.before.as_deref() || entry.change.root != change.root {
                return Err(CONFLICT.into());
            }
            entry.after = Some(&change.after);
        }
        let mut steps = Vec::new();
        for mut step in files.into_values() {
            if step.after == step.before {
                continue;
            }
            if new < old {
                std::mem::swap(&mut step.before, &mut step.after);
            }
            step.check(step.before)?;
            steps.push(step);
        }
        Ok(steps)
    }
}

// Show a single bounded hunk. Revert notifications include only path and line
// counts. File content is returned exclusively on explicit diff reads.
fn diff(path: &str, before: Option<&str>, after: &str, budget: &mut usize) -> Value {
    let lines = |text: &str| text.split_inclusive('\n').count();
    let old = before.unwrap_or("");
    let prefix = old.split_inclusive('\n').zip(after.split_inclusive('\n')).take_while(|(l, r)| l == r).count();
    let suffix = old
        .split_inclusive('\n')
        .rev()
        .zip(after.split_inclusive('\n').rev())
        .take_while(|(l, r)| l == r)
        .count()
        .min(lines(old).min(lines(after)) - prefix);
    let additions = lines(after) - prefix - suffix;
    let deletions = lines(old) - prefix - suffix;
    let mut patch = String::new();
    let complete = if *budget > 0 {
        let left = prefix + usize::from(deletions != 0);
        let right = prefix + usize::from(additions != 0);
        patch = format!("@@ -{left},{deletions} +{right},{additions} @@\n");
        let limit = (*budget).min(48 * 1024);
        let mut full = true;
        'hunk: for (sign, text, n) in [('-', old, deletions), ('+', after, additions)] {
            for line in text.split_inclusive('\n').skip(prefix).take(n) {
                if patch.len() + line.len() + 2 > limit {
                    full = false;
                    break 'hunk;
                }
                patch.push(sign);
                patch.push_str(line);
                if !line.ends_with('\n') {
                    patch.push('\n');
                }
            }
        }
        *budget = budget.saturating_sub(patch.len());
        full
    } else {
        false
    };
    json!({"file":path, "status":if before.is_some() {"modified"} else {"added"},
        "patch":patch,"additions":additions,"deletions":deletions,"more":!complete})
}

struct Transition<'a> {
    dir: &'a Path,
    change: &'a Change,
    before: Option<&'a str>,
    after: Option<&'a str>,
}

impl Transition<'_> {
    fn check(&self, expected: Option<&str>) -> Result<PathBuf> {
        if self.dir.canonicalize().map_err(|_| CONFLICT)? != self.change.root {
            return Err(CONFLICT.into());
        }
        let file = snapshot_target(self.dir, &self.change.path)?;
        match (fs::symlink_metadata(&file), expected) {
            (Err(e), None) if e.kind() == std::io::ErrorKind::NotFound => {}
            (Ok(meta), Some(text))
                if meta.is_file() && !meta.permissions().readonly() && meta.len() == text.len() as u64 =>
            {
                let mut actual = Vec::new();
                fs::File::open(&file)
                    .and_then(|f| f.take(meta.len() + 1).read_to_end(&mut actual))
                    .map_err(|_| CONFLICT)?;
                if actual != text.as_bytes() {
                    return Err(CONFLICT.into());
                }
            }
            _ => return Err(CONFLICT.into()),
        }
        Ok(file)
    }

    fn apply(&self, backwards: bool) -> Result<()> {
        let (expected, next) = if backwards { (self.after, self.before) } else { (self.before, self.after) };
        let file = self.check(expected)?;
        let Some(text) = next else {
            return fs::remove_file(&file).map_err(|e| e.to_string());
        };
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mode = fs::metadata(&file).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o600);
            options.mode(mode);
        }
        // A new path must still be absent. Never rename over an independent creation.
        if expected.is_none() {
            let mut handle = options.open(&file).map_err(|e| e.to_string())?;
            return handle.write_all(text.as_bytes()).and_then(|_| handle.sync_all()).map_err(|e| e.to_string());
        }
        let temp = file.with_file_name(format!(".agentx-{:016x}.tmp", rand::random::<u64>()));
        opencode_util::busy::replace(&file, &temp, &options, text.as_bytes()).map_err(|e| e.to_string())
    }
}

fn apply(steps: &[Transition<'_>], save: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut done = 0;
    let result = steps
        .iter()
        .try_for_each(|step| {
            step.apply(false)?;
            done += 1;
            Ok(())
        })
        .and_then(|_| save());
    if let Err(error) = result {
        let mut incomplete = false;
        for step in steps[..done].iter().rev() {
            if step.apply(true).is_err() {
                incomplete = true;
            }
        }
        if incomplete {
            return Err("File restoration was interrupted. Review the affected files before continuing.".into());
        }
        return Err(error);
    }
    Ok(())
}

impl Session {
    fn index(&self, mid: &str) -> Result<usize> {
        self.messages.iter().position(|v| v["id"] == mid).ok_or_else(|| "Unknown message".into())
    }

    pub(super) fn diff(&self, q: &Query) -> Result<Value> {
        let from = q.get("from").map(|v| self.index(v)).transpose()?.unwrap_or(0);
        let to = q.get("to").map(|v| self.index(v)).transpose()?.unwrap_or(self.messages.len());
        data(Value::Array(self.history.summary(from, to, true)))
    }

    pub(super) fn revert(&mut self, app: &App, stage: Option<&Value>) -> Result<Value> {
        let end = self.messages.len();
        let old = if self.info["revert"]["snapshot"].is_string() {
            self.revert_index().ok_or("Invalid previous undo boundary")?
        } else {
            end
        };
        let (new, event, payload, reply) = if let Some(body) = stage {
            let index = self.index(body["messageID"].as_str().ok_or("Missing message")?)?;
            let mut revert = json!({"messageID":body["messageID"]});
            let rollback = body["files"] != false;
            if rollback {
                revert["snapshot"] = json!(id("snp"));
                revert["files"] = Value::Array(self.history.summary(index, end, false));
            }
            self.info["revert"] = revert.clone();
            (if rollback { index } else { end }, "revert.staged", json!({"revert":revert}), data(revert)?)
        } else {
            self.info.as_object_mut().unwrap().remove("revert");
            (end, "revert.cleared", json!({}), Value::Null)
        };
        self.info["time"]["updated"] = json!(now());
        self.seq += 1;
        let plan = self.history.plan(self.dir(), old, new)?;
        apply(&plan, || self.store(app))?;
        self.seq -= 1;
        self.emit(app, event, payload);
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_util::temp::tempdir;

    fn change(root: &Path, name: &str, before: Option<&str>, after: &str) -> Change {
        Change::new(root.canonicalize().unwrap(), name.into(), before.map(str::to_owned), after.into())
    }

    #[test]
    fn undo_across_multiple_turns_can_redo_after_restart() {
        let root = tempdir().unwrap();
        let path = root.path();
        let mut history = History::default();
        history.record(1, change(path, "a", Some("old"), "one"));
        history.record(1, change(path, "b", None, "created"));
        history.record(4, change(path, "a", Some("one"), "two"));
        let bytes = serde_json::to_vec(&history).unwrap();
        let mut history: History = serde_json::from_slice(&bytes).unwrap();
        fs::write(path.join("a"), "two").unwrap();
        fs::write(path.join("b"), "created").unwrap();
        apply(&history.plan(path, 6, 3).unwrap(), || Ok(())).unwrap();
        assert_eq!(fs::read_to_string(path.join("a")).unwrap(), "one");
        apply(&history.plan(path, 3, 0).unwrap(), || Ok(())).unwrap();
        assert_eq!(fs::read_to_string(path.join("a")).unwrap(), "old");
        assert!(!path.join("b").exists());
        apply(&history.plan(path, 0, 6).unwrap(), || Ok(())).unwrap();
        assert_eq!(fs::read_to_string(path.join("a")).unwrap(), "two");
        assert_eq!(fs::read_to_string(path.join("b")).unwrap(), "created");
        history.truncate(3);
        assert_eq!(history.edits.len(), 2);
    }

    #[test]
    fn conflicts_prevent_partial_undo_and_failed_session_writes_restore_the_previous_state() {
        let root = tempdir().unwrap();
        let path = root.path();
        let mut history = History::default();
        for name in ["a", "b"] {
            history.record(1, change(path, name, Some("first"), "second"));
            fs::write(path.join(name), "second").unwrap();
        }
        fs::write(path.join("b"), "edited").unwrap();
        assert!(history.plan(path, 3, 0).is_err());
        assert_eq!(fs::read_to_string(path.join("a")).unwrap(), "second");
        fs::write(path.join("b"), "second").unwrap();
        let plan = history.plan(path, 3, 0).unwrap();
        let result = apply(&plan, || Err("cannot save".into()));
        assert_eq!(result.unwrap_err(), "cannot save");
        for name in ["a", "b"] {
            assert_eq!(fs::read_to_string(path.join(name)).unwrap(), "second");
        }
        fs::write(path.join("b"), "independent").unwrap();
        assert!(apply(&plan, || Ok(())).is_err());
        assert_eq!(fs::read_to_string(path.join("a")).unwrap(), "second");
        assert_eq!(fs::read_to_string(path.join("b")).unwrap(), "independent");
    }

    #[cfg(unix)]
    #[test]
    fn swapped_parent_symlinks_and_hardlinks_are_refused() {
        let root = tempdir().unwrap();
        let path = root.path();
        let mut history = History::default();
        history.record(1, change(path, "project/file", None, "same"));
        fs::create_dir(path.join("other")).unwrap();
        fs::write(path.join("other/file"), "same").unwrap();
        std::os::unix::fs::symlink(path.join("other"), path.join("project")).unwrap();
        assert!(history.plan(path, 2, 0).is_err());
        fs::remove_file(path.join("project")).unwrap();
        fs::create_dir(path.join("project")).unwrap();
        fs::hard_link(path.join("other/file"), path.join("project/file")).unwrap();
        assert!(history.plan(path, 2, 0).is_err());
        assert_eq!(fs::read_to_string(path.join("other/file")).unwrap(), "same");
    }

    #[test]
    fn journal_excluded_from_exports_and_revert_metadata() {
        let root = tempdir().unwrap();
        let mut s = Session::default();
        s.history.record(0, change(root.path(), "a", Some("same\nPRIVATE\nend\n"), "same\npublic\nend\n"));
        let metadata = s.history.summary(0, 1, false);
        assert_eq!(metadata[0]["additions"], 1);
        assert_eq!(metadata[0]["deletions"], 1);
        assert_eq!(metadata[0]["patch"], "");
        let diff = s.history.summary(0, 1, true);
        assert_eq!(diff[0]["patch"], "@@ -2,1 +2,1 @@\n-PRIVATE\n+public\n");
        let exported = super::super::legacy::export(s, false).unwrap().to_string();
        assert!(!exported.contains("PRIVATE") && !exported.contains("public"));
    }

    #[test]
    fn refuse_an_expired_undo_instead_of_applying_only_surviving_edits() {
        let root = tempdir().unwrap();
        let mut history = History::default();
        let text = "large".repeat(150_000);
        for i in 0..10 {
            history.record(i, change(root.path(), "a", Some(&text), &text));
        }
        assert!(history.edits.len() < 10);
        assert_eq!(history.plan(root.path(), 11, 0).err().unwrap(), EXPIRED);
    }
}
