use super::*;

pub(super) async fn files(root: &Path, ignored: bool) -> Result<Vec<u8>> {
    let mut args =
        vec!["status", "--porcelain=v1", "-z", "--no-renames", "--ignore-submodules=all", "--untracked-files=all"];
    if ignored {
        // Git otherwise silently removes ignored files, even without --force.
        args.push("--ignored=matching");
    }
    let bytes = git(root, &args).await?;
    // Refuse deletion too if the review pane could not show the full list.
    if bytes.iter().filter(|b| **b == 0).count() > 8192 {
        return Err(TOO_BIG.into());
    }
    Ok(bytes)
}

fn summary(status: &[u8], stats: &[u8]) -> Result<Vec<Value>> {
    let mut counts = BTreeMap::new();
    for row in stats.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let mut fields = row.splitn(3, |b| *b == b'\t');
        let mut number =
            || fields.next().and_then(|field| std::str::from_utf8(field).ok()?.parse::<u32>().ok()).unwrap_or(0);
        let values = (number(), number());
        if let Some(name) = fields.next() {
            counts.insert(name, values);
        }
    }
    let mut result = Vec::new();
    for row in status.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let [first, second, b' ', raw @ ..] = row else { return Err(INVALID.into()) };
        let status = if *first == b'D' || *second == b'D' {
            "deleted"
        } else if matches!(first, b'A' | b'?' | b'!') {
            "added"
        } else {
            "modified"
        };
        let file: String = String::from_utf8_lossy(raw).chars().map(|c| if c.is_control() { '�' } else { c }).collect();
        let (additions, deletions) = counts.get(raw).copied().unwrap_or_default();
        result.push(json!({"file":file,"status":status,"additions":additions,"deletions":deletions}));
    }
    Ok(result)
}

pub(super) async fn status(dir: &Path) -> Result<Vec<Value>> {
    let root = checkout(dir)?;
    let linked = linked(&root);
    if linked.is_none() && !is_repository(&root) {
        return Ok(vec![]);
    }
    let ignored = linked.is_some_and(|(_, admin)| inventory::owned(&root, &admin));
    let status = files(&root, ignored).await?;
    if status.is_empty() {
        return Ok(vec![]);
    }
    // Unborn repositories and binary/untracked files have no HEAD line stats.
    let stats = git(
        &root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "--no-renames",
            "--numstat",
            "-z",
            "HEAD",
            "--",
        ],
    )
    .await
    .unwrap_or_default();
    summary(&status, &stats)
}
