//! User-initiated local actions. No model tool or remote protocol calls these.
use crate::{clean, context, state::Turn, workspace};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const MAX_PROMPT: usize = 8192;
const MAX_OUTPUT: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

// Pass a minimal environment to child processes. In particular, no model
// credentials, shell startup scripts, proxy credentials or CI tokens.
fn local_command(program: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(root).env_clear();
    for var in [
        "HOME",
        "PATH",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "USER",
        "LOGNAME",
        "TERM",
        "COLORTERM",
        "SHELL",
        "TMPDIR",
        "TMP",
        "TEMP",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "SystemRoot",
        "WINDIR",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PATHEXT",
        "ProgramFiles",
        "PREFIX",
        "ANDROID_ROOT",
        "ANDROID_DATA",
    ] {
        if let Some(value) = env::var_os(var) {
            cmd.env(var, value);
        }
    }
    cmd
}

// Only quote grouping is supported. There is no shell, variable expansion,
// command substitution or prompt content on the editor command line.
fn editor_args(spec: &str) -> Result<Vec<String>> {
    ensure!(
        spec.len() <= 4096 && !spec.chars().any(char::is_control),
        "Invalid editor setting"
    );
    let mut args = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for c in spec.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None if c.is_whitespace() => {
                if !word.is_empty() {
                    args.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(c),
        }
    }
    if !word.is_empty() {
        args.push(word);
    }
    ensure!(
        quote.is_none() && !args.is_empty(),
        "Check the executable and quotes in VISUAL or EDITOR"
    );
    Ok(args)
}

fn editor_path(name: &str) -> Result<PathBuf> {
    // Avoid searching an untrusted project directory for an editor.
    let path = Path::new(name);
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        ensure!(
            path.components().count() == 1,
            "Use an absolute editor path or an executable name"
        );
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|d| d.is_absolute())
            .map(|d| {
                let mut file = d.join(name);
                if cfg!(windows) && file.extension().is_none() {
                    file.set_extension("exe");
                }
                file
            })
            .find(|p| p.is_file())
            .context("Editor not found in PATH. Check VISUAL or EDITOR")?
    };
    #[cfg(windows)]
    ensure!(
        absolute
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
        "Set VISUAL or EDITOR to an editor executable"
    );
    Ok(absolute)
}

pub fn edit(root: &Path, prompt: &str) -> Result<String> {
    let spec = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|name| env::var(name).ok())
        .find(|s| !s.trim().is_empty())
        .context("Set VISUAL or EDITOR to an editor before launching agentxcode")?;
    edit_with(root, prompt, &spec)
}

fn edit_with(root: &Path, prompt: &str, spec: &str) -> Result<String> {
    ensure!(prompt.len() <= MAX_PROMPT, "Keep the prompt within 8 KiB");
    let args = editor_args(spec)?;
    let executable = editor_path(&args[0])?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("agentxcode-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir()?;
    let mut file = tempfile::Builder::new()
        .prefix("prompt-")
        .suffix(".md")
        .tempfile_in(dir.path())?;
    file.write_all(clean(prompt).as_bytes())?;
    file.flush()?;
    // Close the file before launching so editors can replace it atomically.
    let path = file.into_temp_path();
    let status = local_command(&executable, root)
        .args(&args[1..])
        .arg(&path)
        .status()
        .context("Could not launch the configured editor")?;
    ensure!(
        status.success(),
        "Editor exited unsuccessfully. Draft preserved."
    );
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Invalid editor filename")?;
    let text = workspace::snapshot(dir.path(), name)?;
    ensure!(
        text.len() <= MAX_PROMPT,
        "Edited prompt exceeds 8 KiB. Draft preserved."
    );
    Ok(clean(&text).trim_end_matches('\n').to_owned())
}

fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_dir(), "Choose an unlinked private directory");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Linked directories are not supported"
        );
    }
    Ok(())
}

pub fn export(home: &Path, turns: &[Turn]) -> Result<String> {
    ensure!(!turns.is_empty(), "No conversation to export");
    private_dir(home)?;
    let dir = home.join("exports");
    private_dir(&dir)?;
    // Create a fresh file with exclusive creation. Keep it only after a full
    // write. Render untrusted content verbatim to prevent remote image embeds.
    let mut file = tempfile::Builder::new()
        .prefix("session-")
        .suffix(".md")
        .tempfile_in(&dir)?;
    writeln!(file, "# agentxcode session")?;
    for turn in turns {
        for (name, body) in [
            ("You", context::user_text(&turn.question)),
            ("agentxcode", turn.answer.as_str()),
        ] {
            writeln!(file, "\n## {name}\n")?;
            for line in clean(body).split('\n') {
                writeln!(file, "    {line}")?;
            }
        }
    }
    file.as_file().sync_all()?;
    let (_, path) = file.keep()?;
    Ok(format!("Exported {}", clean(&path.to_string_lossy())))
}

// Only the interactive confirmation flow may enter here. This runs commands
// with the user's own permissions. It provides no filesystem sandbox.
pub fn shell(root: &Path, command: &str, cancel: &AtomicBool) -> Result<String> {
    run(root, command, cancel, TIMEOUT)
}

fn run(root: &Path, command: &str, cancel: &AtomicBool, timeout: Duration) -> Result<String> {
    ensure!(
        !command.trim().is_empty()
            && command.len() <= 2048
            && !command
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            && clean(command) == command,
        "Enter one shell command up to 2048 bytes"
    );
    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
    let mut cmd = platform::command(root, command)?;
    let mut output = platform::capture(&mut cmd)?;
    let mut child = cmd
        .stdin(Stdio::null())
        .spawn()
        .context("Could not start the local shell")?;
    drop(cmd);
    let job = match platform::Job::new(&mut child) {
        Ok(job) => job,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let start = Instant::now();
    let mut data = Vec::new();
    let mut buf = [0; 8192];
    let mut status = None;
    let result = (|| -> Result<String> {
        loop {
            ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
            if start.elapsed() >= timeout {
                bail!("Command timed out");
            }
            match platform::read(&mut output, &mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    let room = MAX_OUTPUT - data.len();
                    data.extend_from_slice(&buf[..n.min(room)]);
                    if n > room {
                        return Ok("Stopped at 64 KiB of output".into());
                    }
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
            if let Some(done) = status {
                return Ok(format!("{done}"));
            }
            status = child.try_wait()?;
            if status.is_none() {
                thread::sleep(Duration::from_millis(15));
            }
        }
    })();
    if status.is_none() {
        job.stop();
        let _ = child.kill();
        let _ = child.wait();
    }
    let footer = result?;
    let text = clean(&String::from_utf8_lossy(&data));
    Ok(if text.is_empty() {
        footer
    } else {
        format!("{}\n{footer}", text.trim_end_matches('\n'))
    })
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    };

    pub(super) fn command(root: &Path, text: &str) -> Result<Command> {
        let sh = if cfg!(target_os = "android") {
            "/system/bin/sh"
        } else {
            "/bin/sh"
        };
        let mut cmd = local_command(Path::new(sh), root);
        cmd.process_group(0).arg("-c").arg(text);
        Ok(cmd)
    }
    pub(super) fn capture(cmd: &mut Command) -> io::Result<UnixStream> {
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        cmd.stdout(OwnedFd::from(writer.try_clone()?))
            .stderr(OwnedFd::from(writer));
        Ok(reader)
    }
    pub(super) fn read(stream: &mut UnixStream, buf: &mut [u8]) -> io::Result<usize> {
        stream.read(buf)
    }
    pub(super) struct Job(i32);
    impl Job {
        pub(super) fn new(child: &mut std::process::Child) -> Result<Self> {
            Ok(Self(i32::try_from(child.id())?))
        }
        pub(super) fn stop(&self) {
            unsafe extern "C" {
                fn kill(pid: i32, signal: i32) -> i32;
            }
            // SAFETY: process_group(0) made our unreaped child leader of its
            // own group. Its PID cannot be recycled before wait. 9 is SIGKILL.
            if self.0 > 1 {
                unsafe {
                    kill(-self.0, 9);
                }
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    };
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::ERROR_BROKEN_PIPE,
        System::{
            JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject},
            Pipes::PeekNamedPipe,
        },
    };

    pub(super) fn command(root: &Path, text: &str) -> Result<Command> {
        let shell = PathBuf::from(env::var_os("SystemRoot").context("Missing SystemRoot")?)
            .join("System32")
            .join("cmd.exe");
        let mut cmd = local_command(&shell, root);
        cmd.args(["/d", "/s", "/c"]).raw_arg(format!("\"{text}\""));
        Ok(cmd)
    }
    pub(super) fn capture(cmd: &mut Command) -> io::Result<io::PipeReader> {
        let (reader, writer) = io::pipe()?;
        cmd.stdout(writer.try_clone()?).stderr(writer);
        Ok(reader)
    }
    pub(super) fn read(stream: &mut io::PipeReader, buf: &mut [u8]) -> io::Result<usize> {
        let mut available = 0;
        // SAFETY: the stream owns the pipe handle and available is writable.
        if unsafe {
            PeekNamedPipe(
                stream.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                return Ok(0);
            }
            return Err(err);
        }
        let n = buf.len().min(available as usize);
        if n == 0 {
            return Ok(0);
        }
        stream.read(&mut buf[..n])
    }
    pub(super) struct Job(OwnedHandle);
    impl Job {
        pub(super) fn new(child: &mut std::process::Child) -> Result<Self> {
            // SAFETY: defaults and no name. A successful call returns an
            // owned job handle whose lifetime is then managed by OwnedHandle.
            let raw = unsafe { CreateJobObjectW(null(), null()) };
            ensure!(!raw.is_null(), "Could not create a Windows job");
            let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
            // SAFETY: both handles stay live throughout assignment.
            if unsafe { AssignProcessToJobObject(raw, child.as_raw_handle()) } == 0 {
                let err = io::Error::last_os_error();
                // A very short command may already have exited.
                if child.try_wait()?.is_none() {
                    return Err(err.into());
                }
            }
            Ok(Self(handle))
        }
        pub(super) fn stop(&self) {
            // SAFETY: this handle refers only to the job we created.
            unsafe {
                TerminateJobObject(self.0.as_raw_handle(), 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_is_private_unique_and_renders_untrusted_text_verbatim() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(export(dir.path(), &[]).is_err());
        fs::write(dir.path().join("fixture"), "private-attachment")?;
        let typed = "Review @fixture\n\n![image](https://example.org/pixel)";
        let turns = [Turn {
            question: format!("{typed}{}", context::attachments(dir.path(), typed)?),
            answer: "\x1b[2JHello".into(),
        }];
        let a = export(dir.path(), &turns)?;
        let b = export(dir.path(), &turns)?;
        assert_ne!(a, b);
        let files = fs::read_dir(dir.path().join("exports"))?.collect::<io::Result<Vec<_>>>()?;
        assert_eq!(files.len(), 2);
        for f in files {
            assert!(f.path().extension().is_some_and(|ext| ext == "md"));
            let exported = fs::read_to_string(f.path())?;
            assert!(exported.contains("Review @fixture"));
            assert!(!exported.contains("private-attachment"));
            assert!(!exported.contains("Attached project files"));
            assert!(exported.contains("\n    ![image]"));
            assert!(!exported.contains('\x1b'));
            assert!(exported.contains("    Hello"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(f.metadata()?.permissions().mode() & 0o077, 0);
            }
        }
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "android")))]
    #[test]
    fn export_refuses_directory_links() -> Result<()> {
        let home = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        std::os::unix::fs::symlink(outside.path(), home.path().join("exports"))?;
        let turns = [Turn {
            question: "private".into(),
            answer: "x".into(),
        }];
        assert!(export(home.path(), &turns).is_err());
        assert_eq!(fs::read_dir(outside.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn editor_arguments_are_literal_and_prompt_size_is_bounded() -> Result<()> {
        assert_eq!(
            editor_args(r#""C:\Program Files\Editor\editor.exe" --wait "$HOME""#)?,
            [r"C:\Program Files\Editor\editor.exe", "--wait", "$HOME"]
        );
        assert!(editor_args("bad 'quote").is_err());
        assert!(editor_args("editor\nnext").is_err());
        assert!(editor_path("./editor").is_err());
        let dir = tempfile::tempdir()?;
        assert!(edit_with(dir.path(), &"x".repeat(MAX_PROMPT + 1), "missing").is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn editor_sanitizes_replacements_without_sending_text_to_the_shell() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("editor script");
        fs::write(&script, r#"printf '\033[2Jnew draft\n' > "$1""#)?;
        let sh = if cfg!(target_os = "android") {
            "/system/bin/sh"
        } else {
            "/bin/sh"
        };
        let setting = format!("{sh} \"{}\"", script.display());
        assert_eq!(
            edit_with(dir.path(), "$(touch unwanted)", &setting)?,
            "new draft"
        );
        assert!(!dir.path().join("unwanted").exists());
        fs::write(script, "exit 1")?;
        assert!(edit_with(dir.path(), "keep it", &setting).is_err());
        Ok(())
    }

    #[test]
    fn local_shell_is_bounded_and_does_not_inherit_provider_variables() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let flag = AtomicBool::new(false);
        let settings = platform::command(dir.path(), "echo ok")?;
        for (key, _) in settings.get_envs() {
            assert!(!key.to_string_lossy().contains("KEY"));
            assert!(!key.to_string_lossy().contains("TOKEN"));
        }
        for command in [
            "",
            "one\ntwo",
            "\x1b[2J",
            "echo \u{202e}evil",
            &"x".repeat(2049),
        ] {
            assert!(shell(dir.path(), command, &flag).is_err());
        }
        let output = shell(dir.path(), "echo foreground", &flag)?;
        assert!(output.contains("foreground"));
        flag.store(true, Ordering::Relaxed);
        assert!(shell(dir.path(), "echo cancelled > marker", &flag).is_err());
        assert!(!dir.path().join("marker").exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn shell_tracks_exit_status_and_stops_large_or_stalled_commands() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let flag = AtomicBool::new(false);
        let result = shell(dir.path(), r"printf '\033[31mhello\n' >&2; exit 7", &flag)?;
        assert!(result.contains("hello") && result.contains('7') && !result.contains('\x1b'));
        let limited = shell(
            dir.path(),
            "while :; do echo abcdefghijklmnopqrstuvwxy; done",
            &flag,
        )?;
        assert!(limited.ends_with("Stopped at 64 KiB of output"));
        let stalled = run(dir.path(), "sleep 15", &flag, Duration::from_millis(50)).unwrap_err();
        assert!(stalled.to_string().contains("timed out"));
        Ok(())
    }
}
