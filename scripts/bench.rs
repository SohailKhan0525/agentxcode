//! Warm CLI startup benchmark. Linux x86-64, no crates required.
//! rustc --edition 2024 -O scripts/bench.rs -o /tmp/agentx-bench-cli
//! /tmp/agentx-bench-cli agentxcode=target/release/agentxcode other=./node_modules/.bin/other
//! Supply the installed entry point to include npm launcher overhead. Standard
//! output is TSV, raw samples go to stderr. No prompts or inference are run.

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
compile_error!("The wait4 rusage layout below requires Linux x86-64.");

use std::{
    env, fs, io,
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{self, Command, ExitStatus, Stdio},
    time::{Instant, SystemTime},
};

const RUNS: usize = 11;
const FLAGS: [&str; 2] = ["--version", "--help"];

#[repr(C)]
#[derive(Default)]
struct Rusage {
    times: [i64; 4], // Two struct timeval fields.
    max_rss_kib: i64,
    remaining: [i64; 13],
}

unsafe extern "C" {
    fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut Rusage) -> i32;
}

fn measure(cmd: &mut Command) -> io::Result<(f64, i64)> {
    let mut status = 0;
    let mut usage = Rusage::default();
    let start = Instant::now();
    let child = cmd.spawn()?;
    loop {
        // SAFETY: This is our only waiter for this child. Both output pointers
        // are valid for the entire call and have Linux x86-64 C ABI layouts.
        if unsafe { wait4(child.id() as i32, &mut status, 0, &mut usage) } != -1 {
            break;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
    let ms = start.elapsed().as_secs_f64() * 1000.;
    let status = ExitStatus::from_raw(status);
    if !status.success() {
        return Err(io::Error::other(format!("{cmd:?} failed with {status}")));
    }
    // On Linux, maximum RSS includes the largest waited-for descendant,
    // not the sum of simultaneous resident sets across the process tree.
    Ok((ms, usage.max_rss_kib))
}

struct Trial {
    name: String,
    version: String,
    flag: &'static str,
    cmd: Command,
    times: Vec<f64>,
    peak_kib: i64,
}

fn run(root: &Path) -> io::Result<()> {
    let bin = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .find(|p| p.join("node").is_file())
        .unwrap_or_else(|| PathBuf::from("/usr/local/bin"));
    let path = format!("{}:/usr/local/bin:/usr/bin:/bin", bin.display());
    let mut trials = vec![];
    for (i, arg) in env::args().skip(1).enumerate() {
        let (name, executable) = arg
            .split_once('=')
            .ok_or_else(|| io::Error::other("expected NAME=EXECUTABLE"))?;
        let executable = env::current_dir()?.join(executable);
        let home = root.join(i.to_string());
        let temp = home.join("tmp");
        let cwd = home.join("empty");
        fs::create_dir_all(&temp)?;
        fs::create_dir(&cwd)?;
        let mut version = String::new();
        for flag in FLAGS {
            let mut cmd = Command::new(&executable);
            cmd.arg(flag)
                .current_dir(&cwd)
                .env_clear()
                .env("HOME", &home)
                .env("TMPDIR", &temp)
                .env("PATH", &path)
                .env("TERM", "xterm-256color")
                .env("LANG", "C.UTF-8")
                .env("NO_COLOR", "1")
                .env("DO_NOT_TRACK", "1")
                .env("NO_TELEMETRY", "1")
                .env("CLINE_TELEMETRY_DISABLED", "1")
                .env("CONTINUE_TELEMETRY_ENABLED", "false")
                .env("OTEL_SDK_DISABLED", "true")
                .env("GEMINI_TELEMETRY_ENABLED", "false")
                .env("QWEN_TELEMETRY_ENABLED", "false")
                .env("PI_SKIP_VERSION_CHECK", "1")
                .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
                .env("OPENCODE_DISABLE_MODELS_FETCH", "true")
                .env("KILO_DISABLE_AUTOUPDATE", "true")
                .env("KILO_DISABLE_MODELS_FETCH", "true")
                .env("CI", "true")
                .stdin(Stdio::null());
            // One unmeasured warm-up per flag. Verify real output before
            // discarding both streams in timed runs.
            let warm = cmd.output()?;
            // Some CLIs (including Kilo) print their help to stderr.
            let output = String::from_utf8_lossy(if warm.stdout.is_empty() {
                &warm.stderr
            } else {
                &warm.stdout
            });
            if !warm.status.success() || output.trim().is_empty() {
                return Err(io::Error::other(format!(
                    "{name} {flag} failed warm-up ({}) or gave no output: {}",
                    warm.status,
                    String::from_utf8_lossy(&warm.stderr)
                )));
            }
            if flag == "--version" {
                version = output.split_whitespace().collect::<Vec<_>>().join(" ");
            }
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
            trials.push(Trial {
                name: name.into(),
                version: version.clone(),
                flag,
                cmd,
                times: Vec::with_capacity(RUNS),
                peak_kib: 0,
            });
        }
    }
    if trials.is_empty() {
        return Err(io::Error::other("supply at least one NAME=EXECUTABLE"));
    }
    eprintln!("cli\tflag\trun\tms\tmaxrss_kib");
    for n in 1..=RUNS {
        for trial in &mut trials {
            let (ms, kib) = measure(&mut trial.cmd)?;
            eprintln!("{}\t{}\t{n}\t{ms:.6}\t{kib}", trial.name, trial.flag);
            trial.times.push(ms);
            trial.peak_kib = trial.peak_kib.max(kib);
        }
    }
    println!("cli\tversion\tflag\truns\tmedian_ms\tp90_ms\tpeak_rss_mib");
    for mut trial in trials {
        trial.times.sort_unstable_by(f64::total_cmp);
        let median = trial.times[RUNS / 2];
        let p90 = trial.times[(RUNS * 9).div_ceil(10) - 1]; // Nearest rank.
        println!(
            "{}\t{}\t{}\t{RUNS}\t{median:.3}\t{p90:.3}\t{:.2}",
            trial.name,
            trial.version,
            trial.flag,
            trial.peak_kib as f64 / 1024.
        );
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let root = env::temp_dir().join(format!("agentx-bench-{}-{stamp}", process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    let result = run(&root);
    let cleaned = fs::remove_dir_all(root);
    result.and(cleaned)
}
