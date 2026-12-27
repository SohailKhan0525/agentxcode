use super::*;
use opencode_util::temp::{TempDir, tempdir};

async fn repository() -> (TempDir, PathBuf, PathBuf) {
    let tmp = tempdir().unwrap();
    let home = realpath(tmp.path()).unwrap();
    let main = home.join("example project");
    fs::create_dir(&main).unwrap();
    git(&main, &["init", "-b", "dev"]).await.unwrap();
    fs::write(main.join("tracked.txt"), "base\n").unwrap();
    fs::write(main.join(".gitignore"), "ignored\n").unwrap();
    git(&main, &["add", "--", "tracked.txt", ".gitignore"]).await.unwrap();
    git(&main, &["-c", "user.email=local@example.invalid", "-c", "user.name=test", "commit", "-m", "base"])
        .await
        .unwrap();
    let id = project(&main)["id"].as_str().unwrap().to_owned();
    (tmp, main, home.join(".agentxcode-worktrees").join(id))
}

#[tokio::test]
async fn non_git_does_not_trigger_discovery_or_link_unrelated_paths() {
    let tmp = tempdir().unwrap();
    let main = realpath(tmp.path()).unwrap();
    let parent = main.join("storage");
    assert_eq!(inventory::list(&main, &parent).await.unwrap(), json!([]));
    assert!(changes::status(&main).await.unwrap().is_empty());
    let before = project(&main);
    fs::create_dir(main.join(".git")).unwrap();
    assert_eq!(project(&main), before);
    assert_eq!(inventory::list(&main, &parent).await.unwrap(), json!([]));
    assert!(changes::status(&main).await.unwrap().is_empty());
    let other = tempdir().unwrap();
    assert!(move_session(&main, &before["id"], &json!({"directory":other.path()})).await.is_err());
    assert!(resolve("../other", &main).is_err());
}

#[tokio::test]
async fn linked_checkout_keeps_project_identity_and_requires_confirmation_for_changes() {
    let (_tmp, main, parent) = repository().await;
    let id = project(&main)["id"].as_str().unwrap().to_owned();
    assert_eq!(resolve(&id, &parent).unwrap(), main);
    assert_eq!(vcs(&main).await.unwrap()["branch"]["current"], "dev");
    let created = inventory::create(&main, &parent, &json!({"name":"test project","branch":"dev"})).await.unwrap();
    let linked = parent.join("test-project");
    assert_eq!(created, json!({"directory":linked}));
    assert_eq!(project(&linked)["id"], id);
    assert_eq!(project(&linked)["canonical"], json!(main));
    assert_eq!(project(&linked)["directory"], json!(linked));
    let saved = json!(id);
    assert_eq!(move_session(&main, &saved, &created).await.unwrap(), linked);
    let list = inventory::list(&main, &parent).await.unwrap();
    assert_eq!(list, json!([{"directory":main},{"directory":linked,"strategy":"git"}]));
    #[cfg(feature = "wire-tests")]
    {
        serde_json::from_value::<opencode_api_types::WorktreeListOutput>(list).unwrap();
        serde_json::from_value::<opencode_api_types::WorktreeCreateOutput>(created).unwrap();
    }
    assert!(changes::status(&linked).await.unwrap().is_empty());
    let mut delete = json!({"directory":linked,"force":false});
    fs::write(linked.join("ignored"), "private").unwrap();
    assert_eq!(inventory::remove(&main, &parent, &delete).await.unwrap_err(), DIRTY);
    fs::write(linked.join("tracked.txt"), "updated\n").unwrap();
    fs::write(linked.join("new file"), "test").unwrap();
    assert_eq!(inventory::remove(&main, &parent, &delete).await.unwrap_err(), DIRTY);
    let status = changes::status(&linked).await.unwrap();
    assert!(status.contains(&json!({"file":"tracked.txt","status":"modified","additions":1,"deletions":1})));
    assert!(status.iter().any(|v| v["file"] == "new file" && v["status"] == "added"));
    assert!(status.iter().any(|v| v["file"] == "ignored"));
    #[cfg(feature = "wire-tests")]
    serde_json::from_value::<opencode_api_types::VcsStatusOutput>(
        json!({"location":{"directory":linked},"data":status}),
    )
    .unwrap();
    delete["force"] = json!(true);
    inventory::remove(&main, &parent, &delete).await.unwrap();
    assert!(!linked.exists());
    assert_eq!(move_session(&linked, &saved, &json!({"directory":main})).await.unwrap(), main);
    assert!(move_session(&linked, &saved, &json!({"directory":main.parent()})).await.is_err());
    assert_eq!(inventory::list(&main, &parent).await.unwrap(), json!([{"directory":main}]));
    assert_eq!(fs::read_to_string(main.join("tracked.txt")).unwrap(), "base\n");
}

#[tokio::test]
async fn force_does_not_discard_unreferenced_commits_or_submodules() {
    let (_tmp, main, parent) = repository().await;
    let mut delete = inventory::create(&main, &parent, &json!({"name":"review"})).await.unwrap();
    let dir = parent.join("review");
    delete["force"] = json!(true);
    git(
        &dir,
        &["-c", "user.email=local@example.invalid", "-c", "user.name=test", "commit", "--allow-empty", "-m", "work"],
    )
    .await
    .unwrap();
    assert!(inventory::remove(&main, &parent, &delete).await.unwrap_err().contains("branch or tag"));
    git(&dir, &["branch", "saved"]).await.unwrap();
    let (_, admin) = linked(&dir).unwrap();
    fs::create_dir(admin.join("modules")).unwrap();
    assert!(inventory::remove(&main, &parent, &delete).await.unwrap_err().contains("submodules"));
    fs::remove_dir(admin.join("modules")).unwrap();
    inventory::remove(&main, &parent, &delete).await.unwrap();
    assert!(!dir.exists());
    git(&main, &["rev-parse", "--verify", "saved"]).await.unwrap();
}

#[tokio::test]
async fn refuses_external_deleted_locked_and_traversing_targets() {
    let (_tmp, main, parent) = repository().await;
    for payload in [
        json!({"name":"../unsafe"}),
        json!({"branch":"--quiet"}),
        json!({"directory":main}),
        json!({"name":".git"}),
        json!({"from":main.parent()}),
    ] {
        assert!(inventory::create(&main, &parent, &payload).await.is_err());
    }
    let created = inventory::create(&main, &parent, &json!({"name":"locked"})).await.unwrap();
    let dir = created["directory"].as_str().unwrap();
    git(&main, &["worktree", "lock", "--", dir]).await.unwrap();
    let external = main.parent().unwrap().join("external");
    git(&main, &["worktree", "add", "--detach", "--", external.to_str().unwrap(), "HEAD"]).await.unwrap();
    let list = inventory::list(&main, &parent).await.unwrap();
    let entries = list.as_array().unwrap();
    assert!(entries.iter().all(|row| row.get("strategy").is_none()));
    assert_eq!(entries.last().unwrap()["directory"], json!(main));
    for path in [main.as_path(), external.as_path(), Path::new(dir), parent.as_path()] {
        assert!(inventory::remove(&main, &parent, &json!({"directory":path,"force":true})).await.is_err());
        assert!(path.is_dir());
    }
    git(&main, &["worktree", "unlock", "--", dir]).await.unwrap();
    inventory::remove(&main, &parent, &json!({"directory":dir,"force":false})).await.unwrap();
    assert!(external.join("tracked.txt").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn checkout_skips_git_hooks_and_refuses_executable_filters_and_linked_storage() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (_tmp, main, parent) = repository().await;
    let hook = main.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&main, parent.parent().unwrap()).unwrap();
    assert!(inventory::create(&main, &parent, &json!({"name":"blocked"})).await.is_err());
    fs::remove_file(parent.parent().unwrap()).unwrap();
    inventory::create(&main, &parent, &json!({"name":"safe"})).await.unwrap();
    assert!(!parent.join("safe/hook-ran").exists());
    assert!(!main.join("hook-ran").exists());
    git(&main, &["config", "filter.custom.clean", "false"]).await.unwrap();
    assert!(inventory::create(&main, &parent, &json!({})).await.unwrap_err().contains("external filters"));
}
