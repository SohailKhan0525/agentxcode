use super::*;
use opencode_util::temp::tempdir;

fn entry() -> Entry {
    Entry {
        info: json!({
            "id":"aut_test", "name":"Review", "projectID":"project", "sessionID":"ses_a", "directory":"/tmp",
            "trigger":{"type":"every","every":"1h"}, "tz":"local",
            "action":{"type":"prompt","prompt":"Review the previous steps","to":{"session":"ses_a"}},
            "status":"active", "nextDueAt":100, "runCount":0, "time":{"created":0,"updated":0}
        }),
        binding: "private".into(),
        claim: None,
    }
}

#[test]
fn claims_are_durable_and_skip_missed_repetitions() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let public = add(dir, entry()).unwrap();
    assert!(public.get("binding").is_none());
    let time = 7_200_000;
    let take = || change(dir, |rows| claim(&mut rows[0], time, false));
    let first = take().unwrap();
    assert_eq!(first.info["nextDueAt"], time + 3_600_000);
    assert!(take().is_err());
    assert!(change(dir, |rows| claim(&mut rows[0], time, true)).is_err());
    change(dir, |rows| {
        finish(&mut rows[0], Ok("Prompted ses_a".into()), time);
        Ok(())
    })
    .unwrap();
    assert!(take().is_err());
    let saved = load(dir).unwrap();
    assert_eq!(saved[0].info["runCount"], 1);
    assert_eq!(saved[0].info["lastOutcome"], "fired");
    assert_eq!(saved[0].info["running"], false);
    #[cfg(feature = "wire-tests")]
    {
        let parsed: opencode_api_types::AutomationInfo = serde_json::from_value(saved[0].info.clone()).unwrap();
        assert_eq!(parsed.run_count, 1);
        assert!(matches!(parsed.action, opencode_api_types::AutomationAction::Prompt(_)));
    }
}

#[test]
fn paused_drafts_cannot_run_and_manual_runs_leave_schedule_intact() {
    let mut row = entry();
    toggle(&mut row, true, 10).unwrap();
    assert!(claim(&mut row, 200, false).is_err());
    assert!(claim(&mut row, 200, true).is_err());
    toggle(&mut row, false, 250).unwrap();
    assert_eq!(row.info["nextDueAt"], 3_600_250);
    claim(&mut row, 260, true).unwrap();
    finish(&mut row, Ok("Prompted ses_a".into()), 290);
    assert_eq!(row.info["nextDueAt"], 3_600_250);
    assert_eq!(row.info["runCount"], 1);
    row.info["expires"] = json!(301);
    assert!(claim(&mut row, 301, true).is_err());
    assert!(maintain(&mut row, 301));
    assert_eq!(row.info["lastOutcome"], "expired");
    assert!(toggle(&mut row, false, 310).is_err());
}

#[test]
fn one_shot_stops_and_interruptions_fail_closed() {
    let mut row = entry();
    row.info["trigger"] = json!({"type":"at","at":"in 1m"});
    assert!(claim(&mut row, 99, false).is_err());
    claim(&mut row, 100, false).unwrap();
    let mut interrupted = row.clone();
    finish(&mut row, Ok("Prompted ses_a".into()), 110);
    assert_eq!(row.info["status"], "done");
    assert!(row.info["nextDueAt"].is_null());
    assert!(claim(&mut row, 120, false).is_err());
    assert!(maintain(&mut interrupted, 400_000));
    assert_eq!(interrupted.info["status"], "paused");
    assert!(claim(&mut interrupted, 410_000, false).is_err());
    finish(&mut interrupted, Err("private provider error".into()), 420_000);
    assert!(!interrupted.info.to_string().contains("private provider error"));
}

#[test]
fn no_command_execution_or_unrecognized_targets() {
    for value in [
        json!({"type":"shell","shell":"echo"}),
        json!({"type":"code","code":"test"}),
        json!({"type":"prompt","prompt":" "}),
        json!({"type":"prompt","prompt":"hello","to":{"subagent":"external"}}),
        json!({"type":"prompt","prompt":"hello","to":{"session":"ses_a","model":"p/m"}}),
    ] {
        assert!(action(&value, "ses_a").is_err());
    }
    let valid = json!({"type":"prompt","prompt":"hello","to":{"subagent":"plan","model":"p/m#low"}});
    assert_eq!(action(&valid, "ses_a").unwrap(), valid);
    assert_eq!(selection(&json!("p/m#low")).unwrap(), json!({"providerID":"p","id":"m","variant":"low"}));
    let mut row = entry();
    assert!(schedule(&mut row.info, &json!({"trigger":{"type":"event"}}), 0).is_err());
    assert!(schedule(&mut row.info, &json!({"trigger":{"type":"every","every":"2h"},"expires":"in 1h"}), 0).is_err());
}

#[test]
fn session_and_connection_drift_prevent_dispatch() {
    let mut target = Endpoint {
        base_url: "http://127.0.0.1:1234".into(),
        api_key: Some("fixture".into()),
        plan_data: None,
        protocol: "chat".into(),
        model: "demo".into(),
        headers: Default::default(),
        variant: None,
        thinking_budget: None,
        guard: Default::default(),
    };
    let mut info =
        json!({"projectID":"demo","location":{"directory":"/tmp"},"model":{"providerID":"test","id":"demo"}});
    let pin = json!(binding(&info, &target).unwrap());
    validate(&pin, &info, &target).unwrap();
    target.api_key = Some("rotated".into());
    assert!(validate(&pin, &info, &target).is_err());
    target.api_key = Some("fixture".into());
    target.variant = Some("high".into());
    assert!(validate(&pin, &info, &target).is_err());
    target.variant = None;
    info["revert"] = json!({});
    assert!(validate(&pin, &info, &target).is_err());
    info["revert"] = Value::Null;
    info["time"]["archived"] = json!(123);
    assert!(validate(&pin, &info, &target).is_err());
}

#[cfg(unix)]
#[test]
fn storage_refuses_public_files_and_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let file = dir.join(FILE);
    add(dir, entry()).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(load(dir).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let target = dir.join("elsewhere");
    fs::rename(&file, &target).unwrap();
    symlink(target, file).unwrap();
    assert!(add(dir, entry()).is_err());
}
