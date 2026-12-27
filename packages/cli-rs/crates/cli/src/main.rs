mod args;
mod askpass;
mod commands;
mod completions;
mod env;
mod help;
mod output;
mod panic;
mod parse;
mod prompt;
mod signals;
mod telemetry;
mod wizard;

#[cfg(test)]
mod tests;

use opencode_util::error;
use std::process::ExitCode;

use parse::Outcome;

fn main() -> ExitCode {
    // `mallopt` is MT-Unsafe, so the allocator is tuned before the log and signal threads start.
    opencode_util::memory::tune();
    env::apply_no_proxy();
    let resume_token = env::take_resume_token();
    // OpenSSH runs this binary as its askpass helper; that mode skips the CLI and its logs.
    if let Some(port) = askpass::port() {
        return ExitCode::from(askpass::run(&port));
    }
    #[cfg(windows)]
    commands::upgrade::sweep();
    let raw: Vec<std::ffi::OsString> = std::env::args_os().collect();
    // Bun decodes the arguments the same way, with U+FFFD for bytes that are not UTF-8. Nothing reads the raw
    // arguments again.
    let args: Vec<String> = raw.iter().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    prompt::init(&args);
    let invocation = match parse::parse(&args, &help::name()) {
        Outcome::Help(path) => return exit(help::show(&path)),
        Outcome::Version => return exit(help::version()),
        Outcome::Completions(shell) => return exit(help::completions(shell)),
        Outcome::Wizard(path) => {
            signals::install();
            let _terminal = signals::on_shutdown("restore the terminal", prompt::restore_terminal);
            return exit(wizard::run(&path, &raw));
        }
        // Effect CLI prints the command's help and the errors, and exits 1.
        Outcome::Usage { path, errors } => {
            let _ = help::show(&path);
            eprint!("{}", help::error_output(&errors, help::colors(), help::stderr_colors()));
            return ExitCode::from(1);
        }
        Outcome::Run(invocation) => invocation,
    };
    let cli = &invocation.cli;
    let context = commands::Context { server: invocation.server.clone(), args, resume_token };
    // The security report must work without creating log files in the profile it checks.
    if matches!(cli.command, Some(args::Command::Doctor { .. })) {
        return exit(commands::run(&context, cli));
    }
    if cli.global.print_logs {
        set_print_logs();
    }
    commands::acp::before_logger(cli);
    let options = telemetry::Options::from_env(cli.global.log_level);
    let channel = options.channel.clone();
    telemetry::install(options);
    signals::install();
    let _terminal = signals::on_shutdown("restore the terminal", prompt::restore_terminal);
    let logged = logged_command(&context.args);
    log::info!(
        version = help::VERSION,
        commit = help::COMMIT,
        channel = channel.as_str(),
        local = channel == "local",
        client = env::client().as_str(),
        command = logged;
        "cli starting"
    );
    if let Some(server) = opencode_util::bundle::server() {
        log::info!(path = server.display().to_string().as_str(); "bundled server");
    }
    let result = commands::run(&context, cli);
    if result.as_ref().is_err_and(|error| error.downcast_ref::<output::Exit>().is_none()) {
        // Error chains can contain URLs, credentials or a provider response.
        log::error!(command = logged; "cli process failed");
    }
    exit(result)
}

/// Never put free-form arguments, URLs, prompt contents or credential values in startup or failure logs.
fn logged_command(args: &[String]) -> &'static str {
    args.first()
        .and_then(|first| args::ROOT.commands.iter().find(|spec| spec.name == first.as_str()))
        .map_or("agentxcode", |spec| spec.name)
}

fn exit(result: error::Result<()>) -> ExitCode {
    let code = match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => ExitCode::from(output::fail(error)),
    };
    telemetry::flush();
    code
}

// Child servers inherit the print-logs setting.
#[allow(unsafe_code)]
fn set_print_logs() {
    // SAFETY: no other thread runs yet; handlers start their runtimes after this.
    unsafe { std::env::set_var("OPENCODE_PRINT_LOGS", "1") };
}
