use super::*;

#[test]
fn argv_allows_quoted_words_and_rejects_shell_operators() {
    assert_eq!(
        arguments(r#"git status -- "file name" 'a|b' """#).unwrap(),
        ["git", "status", "--", "file name", "a|b", ""]
    );
    assert_eq!(
        arguments(r#""C:\Program Files\bin\tool.exe" --version"#).unwrap(),
        [r"C:\Program Files\bin\tool.exe", "--version"]
    );
    for line in ["", "  ", "echo test\n", "a | b", "a; b", "a && b", "echo \"unclosed", "echo $HOME", "a >file"] {
        assert!(arguments(line).is_err());
    }
}

#[test]
fn paged_output_caps_and_drains_binary_data() {
    let mut output = Output::default();
    output.add(b"abc");
    output.add(b"def");
    assert_eq!(output.page(2, 3), json!({"output":"cde","cursor":5,"size":6,"truncated":true}));
    output.add(&vec![b'X'; MAX_BYTES * 2]);
    output.add(b"overflow");
    assert_eq!(output.bytes.len(), MAX_BYTES);
    assert_eq!(output.page(MAX_BYTES - 1, 10)["output"], "X");
    assert_eq!(output.page(usize::MAX, 10)["truncated"], true);
}

#[cfg(unix)]
fn test_job() -> Job {
    Job {
        id: id("job"),
        sid: Some(id("ses")),
        foreground: true,
        dir: "/tmp".into(),
        info: Mutex::new(json!({"status":"running"})),
        output: Mutex::new(Output::default()),
        cancel: CancellationToken::new(),
        done: AtomicBool::new(false),
        removed: AtomicBool::new(false),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn runs_directly_without_provider_secrets() {
    let job = test_job();
    let child = command("env", &job.dir).unwrap().spawn().unwrap();
    let (status, exit) = supervise(&job, child, Duration::from_secs(3)).await;
    assert_eq!((status, exit), ("exited", Some(0)));
    let captured = job.output.lock().unwrap().page(0, MAX_BYTES);
    assert!(captured["output"].as_str().unwrap().lines().all(|line| {
        matches!(
            line.split_once('=').unwrap().0,
            "PATH"
                | "HOME"
                | "TMPDIR"
                | "TMP"
                | "TEMP"
                | "LANG"
                | "USERPROFILE"
                | "SystemRoot"
                | "PREFIX"
                | "LOCALAPPDATA"
        )
    }));
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_and_timeout_terminate_the_process() {
    for cancelled in [true, false] {
        let job = test_job();
        let child = command("sleep 10", &job.dir).unwrap().spawn().unwrap();
        if cancelled {
            job.cancel.cancel();
        }
        let (status, exit) = supervise(&job, child, Duration::from_millis(70)).await;
        assert_eq!(status, if cancelled { "killed" } else { "timeout" });
        assert_eq!(exit, None);
    }
}

#[test]
fn command_credentials_are_blocked_and_output_is_hidden_across_pages() {
    assert!(command("echo API_KEY=example", Path::new("/")).is_err());
    let mut output = Output::default();
    output.add(b"API_");
    output.add(b"KEY=example-fragment");
    assert!(!output.page(8, 8)["output"].as_str().unwrap().contains("example"));
    assert_eq!(output.page(8, 8)["truncated"], true);
}
