use super::*;

pub(super) fn owned(path: &Path, admin: &Path) -> bool {
    line(&admin.join("agentxcode-owner")).is_some_and(|owner| Path::new(&owner) == path)
}

fn inspect(main: &Path, parent: &Path) -> Result<Value> {
    if !is_repository(main) {
        return Ok(json!([]));
    }
    let mut entries = vec![json!({"directory":main})];
    let admin = main.join(".git/worktrees");
    if !admin.is_dir() || admin.is_symlink() {
        return Ok(Value::Array(entries));
    }
    for (n, item) in fs::read_dir(&admin).map_err(|_| "Cannot read Git worktree inventory.")?.enumerate() {
        if n >= 1024 {
            return Err("Too many worktrees. Inspect this repository with Git.".into());
        }
        let item = item.map_err(|_| INVALID)?;
        if !item.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = item.path();
        let Some(pointer) = line(&path.join("gitdir")) else { continue };
        let Some(file) = realpath(&path.join(pointer)) else { continue };
        let Some(root) = file.parent() else { continue };
        if linked(root) != Some((main.to_owned(), path.clone())) || root.to_str().is_none() {
            continue;
        }
        // Existing third-party checkouts remain selectable, without an
        // AgentXCode delete action. Locked checkouts also stay read-only.
        let mut entry = json!({"directory":root});
        if root.parent() == Some(parent) && owned(root, &path) && !path.join("locked").exists() {
            entry["strategy"] = json!("git");
        }
        entries.push(entry);
    }
    // On deletion, the TUI returns to the last non-removable checkout.
    let rank = |e: &Value| (e["strategy"].is_string(), e["directory"].as_str() == main.to_str());
    entries.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a["directory"].as_str().cmp(&b["directory"].as_str())));
    Ok(Value::Array(entries))
}

pub(super) async fn list(main: &Path, parent: &Path) -> Result<Value> {
    let (main, parent) = (main.to_owned(), parent.to_owned());
    tokio::task::spawn_blocking(move || inspect(&main, &parent)).await.map_err(|_| INVALID)?
}

fn private_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Err(e) = builder.create(path)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err("Cannot create the worktree storage directory.".into());
    }
    if !path.is_dir() || path.is_symlink() || realpath(path).as_deref() != Some(path) {
        return Err("Worktree storage must be a local directory without links.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.metadata().map_err(|_| INVALID)?.permissions().mode() & 0o077 != 0 {
            return Err("Worktree storage must be private to your user.".into());
        }
    }
    Ok(())
}

fn destination(parent: &Path, body: &Value) -> Result<PathBuf> {
    if let Some(dir) = body.get("directory")
        && dir.as_str().map(Path::new) != Some(parent)
    {
        return Err("Choose the default AgentXCode worktree directory.".into());
    }
    let name = match body.get("name") {
        Some(v) => v.as_str().ok_or("Invalid worktree name")?.trim().to_owned(),
        None => format!("work-{:08x}", rand::random::<u32>()),
    };
    if name.len() > 80
        || !name.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return Err("Choose 1 to 80 letters, digits, spaces, underscores or hyphens for the worktree.".into());
    }
    let name = name.replace(' ', "-");
    let base = parent.parent().ok_or(INVALID)?;
    opencode_local::paths::ensure_independent(parent).map_err(|_| "Choose storage outside the OpenCode profile.")?;
    private_directory(base)?;
    private_directory(parent)?;
    for i in 1..=10 {
        let target = if i == 1 { parent.join(&name) } else { parent.join(format!("{name}-{i}")) };
        if target.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            return Ok(target);
        }
    }
    Err("Choose an unused worktree name.".into())
}

pub(super) async fn create(main: &Path, parent: &Path, body: &Value) -> Result<Value> {
    if !is_repository(main) || realpath(main).as_deref() != Some(main) {
        return Err(NO_GIT.into());
    }
    let source = if let Some(from) = body.get("from") { target(&project(main)["id"], from)? } else { main.to_owned() };
    let branch = match body.get("branch") {
        None => "HEAD",
        Some(v) => v.as_str().ok_or("Invalid worktree source")?,
    };
    if branch.is_empty()
        || branch.len() > 255
        || branch.starts_with(['-', '/'])
        || branch.contains("..")
        || !branch.bytes().all(|c| c.is_ascii_alphanumeric() || b"_./-".contains(&c))
    {
        return Err("Choose a local branch, tag or commit.".into());
    }
    let revision = format!("{branch}^{{commit}}");
    let hash = git(&source, &["rev-parse", "--verify", "--end-of-options", &revision]).await.map_err(|e| {
        if e == INVALID { "Commit your changes first or choose an existing local revision.".to_owned() } else { e }
    })?;
    let hash = std::str::from_utf8(&hash).map_err(|_| INVALID)?.trim();
    if !matches!(hash.len(), 40 | 64) || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(INVALID.into());
    }
    let target = destination(parent, body)?;
    let path = target.to_str().ok_or(INVALID)?;
    git(main, &["worktree", "add", "--detach", "--", path, hash]).await?;
    let Some((origin, admin)) = linked(&target) else { return Err(INVALID.into()) };
    if origin != main {
        return Err(WRONG_PROJECT.into());
    }
    // Only checkouts created here can ever be removed through this API.
    std::io::Write::write_all(
        &mut fs::File::create_new(admin.join("agentxcode-owner")).map_err(|_| INVALID)?,
        path.as_bytes(),
    )
    .map_err(|_| "Worktree created, but cannot record ownership. Manage it with Git.")?;
    Ok(json!({"directory":target}))
}

pub(super) async fn remove(main: &Path, parent: &Path, body: &Value) -> Result<()> {
    let path = body["directory"].as_str().ok_or(WRONG_PROJECT)?;
    let root = Path::new(path);
    if !root.is_absolute()
        || root == main
        || root.parent() != Some(parent)
        || realpath(root).as_deref() != Some(root)
        || root.is_symlink()
    {
        return Err(WRONG_PROJECT.into());
    }
    let (origin, admin) = linked(root).ok_or(WRONG_PROJECT)?;
    if origin != main || !owned(root, &admin) || admin.join("locked").exists() {
        return Err("Only unlocked AgentXCode worktrees can be removed here.".into());
    }
    if admin.join("modules").try_exists().map_err(|_| INVALID)? {
        return Err("Check initialized submodules and remove this worktree manually with Git.".into());
    }
    // A detached commit may be otherwise unreachable after worktree removal.
    if git(root, &["for-each-ref", "--count=1", "--contains=HEAD", "--format=%(refname)"]).await?.is_empty() {
        return Err("Keep your commits by creating a branch or tag here before deleting this worktree.".into());
    }
    let force = body["force"].as_bool().ok_or("Specify whether to discard changes.")?;
    let dirty = !changes::files(root, true).await?.is_empty();
    if dirty && !force {
        return Err(DIRTY.into());
    }
    let mut args = vec!["worktree", "remove"];
    if dirty {
        args.push("--force");
    }
    args.extend(["--", path]);
    git(main, &args).await?;
    Ok(())
}
