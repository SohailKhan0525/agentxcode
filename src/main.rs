mod context;
mod external;
mod model;
mod protocol;
mod providers;
mod session;
mod state;
mod tui;
mod workspace;

use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use session::{COMMANDS, Session};
use std::{
    env,
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    process::ExitCode,
    sync::atomic::AtomicBool,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn split(input: &str) -> (&str, &str) {
    input
        .trim()
        .split_once(char::is_whitespace)
        .map(|(a, b)| (a, b.trim_start()))
        .unwrap_or((input.trim(), ""))
}

// Only line feeds and tabs can reach the terminal as controls. Also remove
// CSI sequences when present in a single chunk for readable pasted output.
fn clean(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut result = String::with_capacity(text.len());
    while let Some(c) = chars.next() {
        if c == '\u{9b}' || (c == '\x1b' && chars.next_if_eq(&'[').is_some()) {
            for x in chars.by_ref() {
                if ('@'..='~').contains(&x) {
                    break;
                }
            }
        } else if c == '\n'
            || c == '\t'
            || !(c.is_control()
                || matches!(c, '\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        {
            result.push(c);
        }
    }
    result
}

fn usage() {
    println!(
        "agentxcode {VERSION}
Terminal coding assistant · local by default

  agentxcode [DIRECTORY]         Start the interactive interface\n  agentxcode -m PROVIDER/ID      Start with a specific model\n  agentxcode --agent plan        Choose a starting agent
  agentxcode run 'PROMPT'        Ask the selected model or run a /command
  agentxcode run -               Read one prompt from stdin
  agentxcode providers           Browse providers and key names offline
  agentxcode models [PROVIDER] [FILTER] [--live]
                                 Discover locally or browse a provider
  agentxcode setup               Connection instructions
  agentxcode doctor [--json]     Inspect configuration offline
  agentxcode memory ACTION       Manage local notes
  agentxcode files [FILTER]      Browse the current directory
  agentxcode --version           Print the version

Use Ctrl+P or /help in the interface. Set AGENTXCODE_MODEL to select a model
and AGENTXCODE_BASE_URL to change the loopback HTTP server. Set\nAGENTXCODE_PROVIDER to opt in to a remote service. See agentxcode setup."
    );
}

fn start() -> Result<()> {
    let mut argv = env::args().skip(1).peekable();
    let mut model_opt = None;
    let mut agent_opt = None;
    let mut cmd = String::new();
    while let Some(a) = argv.next() {
        match a.as_str() {
            "-m" | "--model" => model_opt = Some(argv.next().context("Expected PROVIDER/ID")?),
            "--agent" => agent_opt = Some(argv.next().context("Expected an agent name")?),
            "run" if cmd.is_empty() => cmd = a,
            _ if cmd == "run" => {
                let rest: Vec<_> = std::iter::once(a).chain(argv).collect();
                return execute(cmd, rest, model_opt, agent_opt);
            }
            _ => {
                cmd = a;
                break;
            }
        }
    }
    execute(cmd, argv.collect(), model_opt, agent_opt)
}

fn execute(
    cmd: String,
    args: Vec<String>,
    model_opt: Option<String>,
    agent_opt: Option<String>,
) -> Result<()> {
    let terminal = io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && !env::var("TERM").is_ok_and(|v| v == "dumb");
    match cmd.as_str() {
        "version" | "--version" | "-v" => {
            println!("{VERSION}");
            return Ok(());
        }
        "help" | "--help" | "-h" => {
            usage();
            return Ok(());
        }
        "" if !terminal => {
            usage();
            return Ok(());
        }
        _ => {}
    }
    let is_directory = !cmd.is_empty()
        && terminal
        && args.is_empty()
        && !matches!(
            cmd.as_str(),
            "run"
                | "doctor"
                | "models"
                | "providers"
                | "setup"
                | "files"
                | "memory"
                | "grep"
                | "read"
                | "hash"
                | "stats"
                | "lines"
                | "outline"
                | "ask"
                | "agent"
                | "edit"
                | "create"
                | "review"
                | "tui"
                | "open"
        )
        && std::path::Path::new(&cmd).is_dir();
    if is_directory {
        env::set_current_dir(&cmd)?;
    }
    let root = env::current_dir()?;
    let home = env::var_os("AGENTXCODE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let base = if cfg!(target_os = "android") {
                env::var_os("HOME")
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            } else {
                env::home_dir()
            };
            base.map(|dir| dir.join(".agentxcode"))
        })
        .context("Set AGENTXCODE_HOME for local state")?;
    let mut session = Session::new(root, home.clone());
    if let Some(arg) = model_opt {
        let (provider, id) = arg.split_once('/').context("Use --model PROVIDER/ID")?;
        session.choose(providers::lookup(provider)?, id, None, None)?;
    }
    if let Some(agent) = agent_opt {
        session.set_agent(&agent)?;
    }
    if is_directory {
        return tui::run(session);
    }
    let mut input = match cmd.as_str() {
        "" | "tui" | "open" => {
            ensure!(args.is_empty(), "Use agentxcode tui");
            ensure!(
                terminal,
                "agentxcode needs a terminal. Use agentxcode run - with piped input"
            );
            return tui::run(session);
        }
        "doctor" => {
            ensure!(
                args.is_empty() || args == ["--json"],
                "Use agentxcode doctor [--json]"
            );
            let service = session.provider()?;
            ensure!(
                !session.model.is_empty(),
                "Invalid AGENTXCODE_MODEL. Use agentxcode models for available IDs."
            );
            if service.name == "custom" {
                service.endpoint()?;
            }
            let provider = if service.local() {
                model::endpoint()?
            } else {
                service.name.to_string()
            };
            let info = json!({"version":VERSION,"platform":env::consts::OS,"arch":env::consts::ARCH,
                "home":home.to_string_lossy(),"provider":provider,"model":session.model,"local":service.local(),"service":service.name});
            if args.is_empty() {
                for (key, value) in info.as_object().unwrap() {
                    println!(
                        "{key:<12} {}",
                        clean(value.as_str().unwrap_or(&value.to_string()))
                    );
                }
            } else {
                println!("{info}");
            }
            return Ok(());
        }
        "run" if args == ["-"] => {
            let mut prompt = String::new();
            io::stdin().take(65537).read_to_string(&mut prompt)?;
            ensure!(prompt.len() <= 65536, "Input exceeds 64 KiB");
            prompt
        }
        "run" => {
            ensure!(
                !args.is_empty() && !args[0].starts_with("--"),
                "Use agentxcode run PROMPT"
            );
            args.join(" ")
        }
        "providers" | "setup" | "memory" | "models" | "files" | "grep" | "read" | "outline"
        | "stats" | "hash" | "lines" | "ask" | "agent" | "review" | "edit" | "create" => {
            format!("/{cmd} {}", args.join(" "))
        }
        _ => bail!("Unknown command. Try agentxcode --help"),
    };
    if cmd == "run"
        && let Some(line) = input.trim().strip_prefix('/')
    {
        let (name, arg) = split(line);
        let canonical = session::canonical(name)
            .context("Unknown command. Use /help or try a direct agentxcode command.")?;
        match canonical {
            "editor" | "settings" | "exit" | "copy" | "open" | "cd" => {
                bail!("Open agentxcode in a terminal to use this action.")
            }
            "connect" if arg.is_empty() => input = "/providers".into(),
            "themes" if arg.is_empty() => {
                println!("reef\niris\nember");
                return Ok(());
            }
            _ => input = format!("/{canonical} {arg}"),
        }
    }
    let cancel = AtomicBool::new(false);
    let mut stdout = io::stdout().lock();
    let mut error = Ok(());
    session.run(
        &input,
        |chunk| {
            if error.is_ok() {
                error = stdout
                    .write_all(clean(chunk).as_bytes())
                    .and_then(|_| stdout.flush());
                if error.is_err() {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        },
        &cancel,
    )?;
    error?;
    writeln!(stdout)?;
    if session.pending() {
        eprintln!("Preview only. Use agentxcode tui to review and apply changes in one session.");
    }
    Ok(())
}

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("agentxcode · {}", clean(&format!("{e:#}")));
            if e.is::<state::MissingKey>() {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn strip_terminal_controls() {
        assert_eq!(
            super::clean("a\u{001b}[2Jb\u{0007}\u{202e}c\n\t"),
            "abc\n\t"
        );
        assert_eq!(super::clean("\u{009b}0m🔬\u{2068}"), "🔬");
    }
}
