//! A single locked file controls the host registration and its token family.
//! Keep the lock across refresh, including the network round trip, so a second
//! terminal cannot spend the same rotating refresh token.
use super::{Profile, Result};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PRIVATE: &str = "Cannot access private AgentXCode ChatGPT storage. Check permissions and remove links.";
const BUSY: &str = "Another terminal is updating the ChatGPT account. Try again shortly.";
const LIMIT: u64 = 512 * 1024;

pub(super) struct Guard {
    _lock: File,
    file: PathBuf,
    pub profile: Profile,
}

fn check(path: &Path, directory: bool) -> Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(PRIVATE.into()),
    };
    if !(if directory { meta.is_dir() } else { meta.is_file() }) {
        return Err(PRIVATE.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 || (!directory && meta.nlink() != 1) {
            return Err(PRIVATE.into());
        }
    }
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err(PRIVATE.into());
    }
    Ok(true)
}

fn root(data: &Path) -> Result<PathBuf> {
    let dir = data.join("chatgpt");
    opencode_local::paths::ensure_independent(&dir).map_err(|_| PRIVATE)?;
    if data.is_symlink() {
        return Err(PRIVATE.into());
    }
    Ok(dir)
}

fn read(path: &Path) -> Result<Option<Profile>> {
    if !check(path, false)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(path).and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes)).map_err(|_| PRIVATE)?;
    if bytes.len() as u64 > LIMIT {
        return Err(PRIVATE.into());
    }
    let profile = serde_json::from_slice(&bytes).map_err(|_| PRIVATE)?;
    Ok(Some(profile))
}

pub(super) fn current(data: &Path) -> Result<Option<Profile>> {
    let dir = root(data)?;
    if !check(&dir, true)? {
        return Ok(None);
    }
    read(&dir.join("account.json"))
}

fn prepare(data: &Path) -> Result<(File, PathBuf)> {
    let dir = root(data)?;
    if !check(&dir, true)? {
        let mut options = fs::DirBuilder::new();
        options.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut options, 0o700);
        options.create(&dir).map_err(|_| PRIVATE)?;
    }
    if !check(&dir, true)? {
        return Err(PRIVATE.into());
    }
    let lock = dir.join("account.lock");
    let mut options = fs::OpenOptions::new();
    options.write(true).read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if !check(&lock, false)? {
        options.create_new(true);
    }
    let handle = options.open(lock).map_err(|_| PRIVATE)?;
    Ok((handle, dir.join("account.json")))
}

impl Guard {
    fn open(file: PathBuf, handle: File) -> Result<Self> {
        let profile = if let Some(profile) = read(&file)? {
            profile
        } else {
            let profile = Profile::new();
            crate::service::write_private(&file, &profile).map_err(|_| PRIVATE)?;
            profile
        };
        Ok(Self { profile, _lock: handle, file })
    }

    pub fn begin(data: &Path) -> Result<Self> {
        let (handle, file) = prepare(data)?;
        handle.try_lock().map_err(|_| BUSY)?;
        Self::open(file, handle)
    }

    pub async fn acquire(data: &Path) -> Result<Self> {
        let (handle, file) = prepare(data)?;
        let start = Instant::now();
        loop {
            match handle.try_lock() {
                Ok(()) => return Self::open(file, handle),
                Err(fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(25) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(_) => return Err(BUSY.into()),
            }
        }
    }

    pub fn save(&mut self) -> Result<()> {
        self.profile.revision = opencode_local::id::v4();
        if !check(self.file.parent().ok_or(PRIVATE)?, true)? || !check(&self.file, false)? {
            return Err(PRIVATE.into());
        }
        crate::service::write_private(&self.file, &self.profile).map_err(|_| PRIVATE.into())
    }
}
