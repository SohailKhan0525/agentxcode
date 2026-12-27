//! Offline diagnostics. Keep report fields static so paths, account identifiers,
//! environment values, settings and filesystem errors never enter shared output.
use opencode_local::{channel::Channels, paths::Paths, registration::Files};
use serde::Serialize;
use std::{env, fs, io, path::Path};

#[derive(Serialize)]
struct Check {
    id: &'static str,
    status: &'static str,
    message: &'static str,
}

#[derive(Serialize)]
struct Report {
    status: &'static str,
    warnings: usize,
    checks: Vec<Check>,
}

impl Report {
    fn add(&mut self, id: &'static str, status: &'static str, message: &'static str) {
        if status == "warning" {
            self.status = "warning";
            self.warnings += 1;
        }
        self.checks.push(Check { id, status, message });
    }

    fn storage(&mut self, paths: &Paths) {
        let registration = Files::new(paths, &Channels::from_env().channel).file;
        for (name, path) in [
            ("api_keys", paths.data.join("native-credentials.json")),
            ("service_registration", registration),
            ("chatgpt", paths.data.join("chatgpt/account.json")),
        ] {
            let parent = path.parent().unwrap();
            let check = inspect(parent, true, name == "chatgpt").and_then(|_| inspect(&path, false, true));
            match check {
                Ok(true) => self.add(name, "ok", "Storage checks passed."),
                Ok(false) => self.add(name, "info", "No saved file."),
                Err(()) => {
                    self.add(name, "warning", "Check file ownership, links and access. Limit access to your account.")
                }
            }
        }
        match sessions(&paths.data.join("rust-sessions")) {
            Ok(true) => self.add("sessions", "ok", "Session storage checks passed."),
            Ok(false) => self.add("sessions", "info", "No session directory yet."),
            Err(()) => self.add("sessions", "warning", "Session check incomplete. Review file ownership, permissions and links. The scan stops at 4096 entries."),
        }
        #[cfg(unix)]
        self.add(
            "permissions",
            "info",
            "Use mode 600 for private files and 700 for private directories. Stored credentials are unencrypted.",
        );
        #[cfg(not(unix))]
        self.add("permissions", "info", "Access control lists were not checked. Review access under file properties. Stored credentials are unencrypted.");
    }

    fn settings(&mut self, paths: &Paths, project: &Path) {
        if inspect(&paths.config, true, false).is_err() {
            self.add("config", "warning", "Check settings directory ownership and permissions before enabling tools.");
            return;
        }
        match crate::providers::diagnostic_flags(project, &paths.config) {
            Ok((manual, mcp)) => {
                self.add("config", "ok", "Settings loaded without contacting providers.");
                if manual {
                    self.add(
                        "model_discovery",
                        "warning",
                        "Manual model discovery requested. Verify custom model IDs or remove the discovery override.",
                    );
                }
                if mcp {
                    self.add(
                        "mcp",
                        "warning",
                        "MCP servers are enabled. Review trusted programs before discovery starts them.",
                    );
                }
            }
            Err(_) => self.add("config", "warning", "Cannot load settings. Check JSON syntax and read permissions."),
        }
        if !crate::plugins::commands(&paths.config).is_empty() {
            self.add("plugins", "warning", "Local command plugins are enabled. Verify their programs before use.");
        }
    }

    fn tools(&mut self, enabled: impl Fn(&str) -> bool) {
        for (key, id, message) in [
            (
                "AGENTXCODE_ALLOW_SHELL",
                "shell",
                "Unset AGENTXCODE_ALLOW_SHELL to disable model-requested shell commands.",
            ),
            ("AGENTXCODE_ALLOW_JOBS", "jobs", "Unset AGENTXCODE_ALLOW_JOBS to disable direct command execution."),
            ("AGENTXCODE_ALLOW_MCP", "mcp_default", "Unset AGENTXCODE_ALLOW_MCP to require explicit server opt-in."),
            #[cfg(unix)]
            ("AGENTXCODE_TERMINAL", "terminal", "Unset AGENTXCODE_TERMINAL to disable session shells."),
        ] {
            if enabled(key) {
                self.add(id, "warning", message);
            }
        }
    }

    fn scan() -> Self {
        let mut report = Self { status: "ok", warnings: 0, checks: vec![] };
        match Paths::from_env() {
            Ok(paths) => {
                report.storage(&paths);
                if let Ok(project) = env::current_dir() {
                    report.settings(&paths, &project);
                } else {
                    report.add("config", "warning", "Cannot inspect settings. Start in a readable project directory.");
                }
            }
            Err(_) => report.add(
                "profile",
                "warning",
                "Cannot inspect the local profile. Check HOME, XDG settings and linked directories.",
            ),
        }
        report.tools(|key| env::var(key).as_deref() == Ok("1"));
        if env::var_os("AGENTXCODE_VOICE_COMMAND").is_some() {
            report.add("voice", "warning", "Verify the recording program or unset AGENTXCODE_VOICE_COMMAND.");
        }
        let (status, limit) = match crate::inference::limits::parallelism() {
            Some(1) => ("info", "One model request at a time in this service."),
            Some(2) => ("info", "Up to two concurrent model requests in this service."),
            Some(_) => ("info", "Up to three concurrent model requests in this service."),
            None => ("warning", "Set AGENTXCODE_MAX_PARALLEL_REQUESTS to 1, 2 or 3. Using one request at a time."),
        };
        report.add("parallel_requests", status, limit);
        report.add("scope", "info", "Checks reflect this shell. Restart the service after changing its environment.");
        report
    }
}

// Do not open credential files or transcripts. An absent file is normal for a
// new profile. Shared profile directories must not be writable by other users.
fn inspect(path: &Path, directory: bool, private: bool) -> Result<bool, ()> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(()),
    };
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw()
            || (!directory && meta.nlink() != 1)
            || meta.mode() & (if private { 0o077 } else { 0o022 }) != 0
        {
            return Err(());
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err(());
    }
    Ok(true)
}

fn sessions(dir: &Path) -> Result<bool, ()> {
    if !inspect(dir, true, true)? {
        return Ok(false);
    }
    for (index, entry) in fs::read_dir(dir).map_err(|_| ())?.enumerate() {
        if index >= 4096 {
            return Err(());
        }
        let path = entry.map_err(|_| ())?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            inspect(&path, false, true)?;
        }
    }
    Ok(true)
}

pub fn run() {
    let mut args = env::args_os().skip(2);
    let (flag, extra) = (args.next(), args.next());
    let usage = "agentxcode doctor [--json]";
    if extra.is_none() && flag.as_ref().is_some_and(|s| s == "--help" || s == "-h") {
        println!("{usage}\nCheck local storage and optional tools offline without making changes.");
        return;
    }
    if extra.is_some() || flag.as_ref().is_some_and(|s| s != "--json") {
        eprintln!("{usage}");
        std::process::exit(2);
    }
    let report = Report::scan();
    if flag.is_some() {
        println!("{}", serde_json::to_string(&report).expect("static diagnostic fields"));
    } else {
        println!("AgentXCode · Local security checks");
        for check in report.checks {
            println!("[{}] {} — {}", check.status, check.id.replace('_', " "), check.message);
        }
        println!("Found {} warning(s). No changes made.", report.warnings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_util::temp::tempdir;

    fn profile(home: &Path) -> Paths {
        Paths::from_vars(|key| (key == "HOME").then(|| home.as_os_str().to_owned())).unwrap()
    }

    #[test]
    fn empty_storage_stays_empty_and_tool_flags_are_actionable() {
        let dir = tempdir().unwrap();
        let mut report = Report { status: "ok", warnings: 0, checks: vec![] };
        report.storage(&profile(dir.path()));
        assert_eq!(report.warnings, 0);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        report.tools(|key| key == "AGENTXCODE_ALLOW_SHELL" || key == "AGENTXCODE_ALLOW_JOBS");
        let json = serde_json::to_value(report).unwrap();
        assert_eq!(json["status"], "warning");
        assert_eq!(json["warnings"], 2);
        assert!(json.to_string().contains("AGENTXCODE_ALLOW_JOBS"));
    }

    #[test]
    fn manual_models_and_mcp_are_flagged_without_exposing_settings() {
        let temp = tempdir().unwrap();
        let paths = profile(temp.path());
        fs::create_dir_all(&paths.config).unwrap();
        fs::create_dir(temp.path().join(".git")).unwrap();
        let file = paths.config.join("agentxcode.json");
        let settings = r#"{
            "providers":{"private-provider":{"settings":{"discovery":false,"apiKey":"private-key"}}},
            "mcp":{"servers":{"private-server":{"enabled":true,"type":"local","command":["private-command"]}}}
        }"#;
        fs::write(&file, settings).unwrap();
        let mut report = Report { status: "ok", warnings: 0, checks: vec![] };
        report.settings(&paths, temp.path());
        assert_eq!(report.warnings, 2);
        let output = serde_json::to_string(&report).unwrap();
        assert!(output.contains("model_discovery") && output.contains("mcp"));
        assert!(!output.contains("private-") && !output.contains(temp.path().to_str().unwrap()));
        assert_eq!(fs::read_to_string(file).unwrap(), settings);
    }

    #[cfg(unix)]
    #[test]
    fn flags_permissions_and_links_without_reading_or_changing_credentials() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = tempdir().unwrap();
        let paths = profile(temp.path());
        let dir = paths.data.join("rust-sessions");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let keys = paths.data.join("native-credentials.json");
        fs::write(&keys, b"DUMMY-SECRET").unwrap();
        fs::set_permissions(&keys, fs::Permissions::from_mode(0o644)).unwrap();
        let session = dir.join("ses_dummy.json");
        symlink(&keys, &session).unwrap();
        let mut report = Report { status: "ok", warnings: 0, checks: vec![] };
        report.storage(&paths);
        assert_eq!(report.warnings, 2);
        let output = serde_json::to_string(&report).unwrap();
        assert!(!output.contains("DUMMY-SECRET") && !output.contains("ses_dummy"));
        assert_eq!(fs::metadata(&keys).unwrap().permissions().mode() & 0o777, 0o644);
        assert!(session.is_symlink());
        fs::remove_file(&session).unwrap();
        fs::set_permissions(&keys, fs::Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&keys, &session).unwrap();
        assert_eq!(inspect(&keys, false, true), Err(()));
        fs::remove_file(&session).unwrap();
        assert_eq!(inspect(&keys, false, true), Ok(true));
    }
}
