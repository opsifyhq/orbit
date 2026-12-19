//! Git plumbing for a human-reviewed object, separate from ordinary auto-mode writes.
use super::*;
use orbit_contracts::proposal::{branch_name, valid_oid, GitProposal, Proposal};
use orbit_contracts::review::ReviewEvidence;

/// A proposal of either contract version, as the functions here need it: the Git
/// change to inspect, and the identity the evidence is bound to.
pub(crate) trait Reviewed: Clone + PartialEq {
    fn git(&self) -> &GitProposal;
    fn git_mut(&mut self) -> &mut GitProposal;
    fn sound(&self) -> bool;
    fn id(&self) -> String;
    fn describes(&self, evidence: &ReviewEvidence) -> bool;
}

impl Reviewed for GitProposal {
    fn git(&self) -> &GitProposal {
        self
    }
    fn git_mut(&mut self) -> &mut GitProposal {
        self
    }
    fn sound(&self) -> bool {
        self.valid()
    }
    fn id(&self) -> String {
        self.digest()
    }
    fn describes(&self, evidence: &ReviewEvidence) -> bool {
        evidence.valid_for(self)
    }
}

impl Reviewed for Proposal {
    fn git(&self) -> &GitProposal {
        Proposal::git(self)
    }
    fn git_mut(&mut self) -> &mut GitProposal {
        Proposal::git_mut(self)
    }
    fn sound(&self) -> bool {
        self.valid()
    }
    fn id(&self) -> String {
        self.digest()
    }
    fn describes(&self, evidence: &ReviewEvidence) -> bool {
        evidence.valid_for_proposal(self)
    }
}

/// The tree of a commit in this checkout. GitLab's branch and commit reads carry no
/// tree id, so a merge request proposal takes it from the object itself (#697).
pub(crate) async fn tree_of(
    root: &Path,
    commit: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<String> {
    anyhow::ensure!(valid_oid(commit), "unsupported object identity");
    ensure_safe_repo_config(root, cancel).await?;
    object(root, &format!("{commit}^{{tree}}"), cancel).await
}

async fn inspect(root: &Path, args: &[&str], cancel: &CancellationToken) -> anyhow::Result<String> {
    let mut cmd = git_command(root);
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args(args);
    let output = run_git(cmd, cancel, GIT_LOCAL_TIMEOUT, "review").await?;
    anyhow::ensure!(
        output.status.success() && output.stdout.len() <= 32768,
        "Git proposal cannot be inspected completely"
    );
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches('\n')
        .to_owned())
}

async fn object(root: &Path, name: &str, cancel: &CancellationToken) -> anyhow::Result<String> {
    let oid = inspect(
        root,
        &["rev-parse", "--verify", "--end-of-options", name],
        cancel,
    )
    .await?;
    anyhow::ensure!(valid_oid(&oid), "unsupported object identity");
    Ok(oid)
}

/// The branch a push is compared with when the run names none: the remote's default
/// branch as the clone recorded it (`origin/HEAD`), else `main`. A shallow clone has no
/// other remote branch, so a repository whose default is not `main` could not be
/// reviewed against `main`.
pub(crate) async fn default_base(root: &Path, cancel: &CancellationToken) -> String {
    let recorded = async {
        ensure_safe_repo_config(root, cancel).await.ok()?;
        let name = inspect(
            root,
            &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"],
            cancel,
        )
        .await
        .ok()?;
        name.strip_prefix("origin/")
            .filter(|branch| branch_name(branch))
            .map(str::to_owned)
    };
    recorded.await.unwrap_or_else(|| "main".into())
}

pub(crate) async fn snapshot<P: Reviewed>(
    root: &Path,
    proposal: &mut P,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    ensure_safe_repo_config(root, cancel).await?;
    let p = proposal.git_mut();
    let head = object(root, "HEAD", cancel).await?;
    let commit = p.operation == "repo.commit";
    if commit {
        p.branch = inspect(root, &["symbolic-ref", "--short", "HEAD"], cancel).await?;
        anyhow::ensure!(branch_name(&p.branch), "invalid local branch");
        stage_workspace_changes(root, cancel).await?;
    }
    let tree = inspect(root, &["write-tree"], cancel).await?;
    if !commit {
        anyhow::ensure!(
            tree == object(root, "HEAD^{tree}", cancel).await?,
            "uncommitted staged changes"
        )
    }
    let base = if commit {
        head.clone()
    } else {
        object(
            root,
            &format!("refs/remotes/origin/{}^{{commit}}", p.base),
            cancel,
        )
        .await?
    };
    let paths = inspect(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-only",
            "-z",
            &base,
            &tree,
            "--",
        ],
        cancel,
    )
    .await?;
    p.paths = paths.split_terminator('\0').map(String::from).collect();
    p.base_sha = base;
    p.head = head;
    p.tree = tree;
    anyhow::ensure!(
        proposal.sound(),
        "invalid or oversized change, or no changes to commit"
    );
    Ok(())
}

pub(crate) async fn recheck<P: Reviewed>(
    root: &Path,
    p: &P,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    ensure_safe_repo_config(root, cancel).await?;
    anyhow::ensure!(
        p.sound()
            && object(root, "HEAD", cancel).await? == p.git().head
            && inspect(root, &["write-tree"], cancel).await? == p.git().tree,
        "HEAD or staged tree changed"
    );
    let mut current = p.clone();
    snapshot(root, &mut current, cancel).await?;
    anyhow::ensure!(current == *p, "reviewed change is stale");
    Ok(())
}

/// Like [`inspect`], for output that is not a short line: file lists and blobs. The
/// caller bounds the size, here or by asking Git for the size first.
async fn raw(
    root: &Path,
    args: &[&str],
    limit: u64,
    cancel: &CancellationToken,
) -> anyhow::Result<Vec<u8>> {
    let mut cmd = git_command(root);
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args(args);
    let output = run_git(cmd, cancel, GIT_LOCAL_TIMEOUT, "review").await?;
    anyhow::ensure!(
        output.status.success() && output.stdout.len() as u64 <= limit,
        "Git change cannot be read completely"
    );
    Ok(output.stdout)
}

/// One side of a changed file, read from the object store and classified by its bytes.
enum Side {
    Absent,
    Text(String),
    Binary,
    Large,
    Module,
}

async fn side(
    root: &Path,
    mode: &str,
    id: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<(Side, Option<u64>)> {
    use orbit_contracts::review::MAX_BLOB_BYTES;
    if mode == "000000" {
        return Ok((Side::Absent, None));
    }
    if mode == "160000" {
        return Ok((Side::Module, None));
    }
    anyhow::ensure!(valid_oid(id), "unsupported object identity");
    let size: u64 = inspect(root, &["cat-file", "-s", id], cancel)
        .await?
        .parse()?;
    if size > MAX_BLOB_BYTES {
        return Ok((Side::Large, Some(size)));
    }
    let bytes = raw(root, &["cat-file", "blob", id], MAX_BLOB_BYTES, cancel).await?;
    // The content decides, not `.gitattributes`: the agent can write that file.
    let content = match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Side::Text(text),
        _ => Side::Binary,
    };
    Ok((content, Some(size)))
}

/// What a reviewer is shown for `p`: every changed file between the two objects the
/// proposal names, with its patch or the reason there is none. Nothing here changes what
/// is approved; it only describes it. `secrets` are credentials this worker holds, which
/// must not travel in a patch.
pub(crate) async fn evidence<P: Reviewed>(
    root: &Path,
    proposal: &P,
    secrets: &[String],
    cancel: &CancellationToken,
) -> anyhow::Result<orbit_contracts::review::ReviewEvidence> {
    use orbit_contracts::review::*;
    ensure_safe_repo_config(root, cancel).await?;
    let p = proposal.git();
    let target = ReviewEvidence::target_of(p).to_owned();
    // The same comparison as `snapshot`: the base commit against the reviewed object,
    // without rename detection and without a merge base.
    let listing = raw(
        root,
        &[
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            &p.base_sha,
            &target,
            "--",
        ],
        4 * 1024 * 1024,
        cancel,
    )
    .await?;
    let mut fields = listing.split(|b| *b == 0).filter(|f| !f.is_empty());
    let mut entries = Vec::new();
    while let Some(meta) = fields.next() {
        let meta = std::str::from_utf8(meta)?;
        let path = String::from_utf8(fields.next().unwrap_or_default().to_vec())?;
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        anyhow::ensure!(
            parts.len() == 5 && !path.is_empty(),
            "unexpected Git output"
        );
        entries.push((
            parts[0].to_owned(),
            parts[1].to_owned(),
            parts[2].to_owned(),
            parts[3].to_owned(),
            path,
        ));
    }
    let files_omitted = entries.len().saturating_sub(MAX_FILES) as u32;
    entries.truncate(MAX_FILES);
    let removed: std::collections::HashMap<String, String> = entries
        .iter()
        .filter(|e| e.1 == "000000" && e.0 != "160000")
        .map(|e| (e.2.clone(), e.4.clone()))
        .collect();
    let mut total = 0usize;
    let mut files = Vec::with_capacity(entries.len());
    for (old_mode, new_mode, old_id, new_id, path) in entries {
        let (old, old_bytes) = side(root, &old_mode, &old_id, cancel).await?;
        let (new, new_bytes) = side(root, &new_mode, &new_id, cancel).await?;
        let change = match (&old, &new) {
            (Side::Absent, _) => FileChange::Added,
            (_, Side::Absent) => FileChange::Deleted,
            _ => FileChange::Modified,
        };
        let link = [&old_mode, &new_mode].iter().any(|m| *m == "120000");
        let mut file = ReviewFile {
            same_content_as: (change == FileChange::Added)
                .then(|| removed.get(&new_id).cloned())
                .flatten(),
            path,
            change,
            kind: FileKind::Text,
            old_bytes,
            new_bytes,
            additions: None,
            deletions: None,
            patch: None,
            withheld: None,
            redacted: false,
            old_id: (change != FileChange::Added).then_some(old_id),
            new_id: (change != FileChange::Deleted).then_some(new_id),
            old_mode: (change != FileChange::Added).then_some(old_mode),
            new_mode: (change != FileChange::Deleted).then_some(new_mode),
        };
        let text = |s: &Side| match s {
            Side::Text(t) => Some(t.clone()),
            Side::Absent => Some(String::new()),
            _ => None,
        };
        if matches!(old, Side::Module) || matches!(new, Side::Module) {
            // A pointer change is described by its IDs. A submodule replaced by a file is
            // not: `complete` then needs the content, which this view does not carry.
            file.kind = FileKind::Submodule;
        } else if matches!(old, Side::Large) || matches!(new, Side::Large) {
            (file.kind, file.withheld) = (FileKind::Unread, Some(Withheld::TooLarge));
        } else if let (Some(before), Some(after)) = (text(&old), text(&new)) {
            file.kind = if link {
                FileKind::Symlink
            } else {
                FileKind::Text
            };
            let diff = similar::TextDiff::from_lines(&before, &after);
            let count = |tag| diff.iter_all_changes().filter(|c| c.tag() == tag).count() as u32;
            file.additions = Some(count(similar::ChangeTag::Insert));
            file.deletions = Some(count(similar::ChangeTag::Delete));
            let mut patch = diff.unified_diff().context_radius(3).to_string();
            for secret in secrets.iter().filter(|s| s.len() >= 8) {
                if patch.contains(secret.as_str()) {
                    patch = patch.replace(secret.as_str(), REDACTION_MARK);
                    file.redacted = true;
                }
            }
            if patch.len() > MAX_PATCH_BYTES {
                (file.withheld, file.redacted) = (Some(Withheld::TooLarge), false);
            } else if total + patch.len() > MAX_TOTAL_PATCH_BYTES {
                (file.withheld, file.redacted) = (Some(Withheld::Budget), false);
            } else {
                total += patch.len();
                file.patch = Some(patch);
            }
        } else {
            (file.kind, file.withheld) = (FileKind::Binary, Some(Withheld::Binary));
        }
        files.push(file);
    }
    let mut evidence = ReviewEvidence {
        version: 1,
        digest: proposal.id(),
        base: p.base_sha.clone(),
        target,
        files,
        files_omitted,
    };
    // The limits above count patch bytes; JSON escaping can add to them. Give up patches
    // from the end, visibly, rather than lose the whole record at the API's size limit.
    while serde_json::to_vec(&evidence)?.len() > MAX_EVIDENCE_BYTES {
        let Some(file) = evidence.files.iter_mut().rev().find(|f| f.patch.is_some()) else {
            break;
        };
        (file.patch, file.withheld, file.redacted) = (None, Some(Withheld::Budget), false);
    }
    anyhow::ensure!(
        proposal.describes(&evidence),
        "change does not match the proposal"
    );
    Ok(evidence)
}

/// Create exactly the approved tree with exactly its approved parent. Compare-and-swap
/// the named ref so a changed HEAD cannot silently become the parent or destination.
pub(crate) async fn commit<P: Reviewed>(
    root: &Path,
    proposal: &P,
    message: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    recheck(root, proposal, cancel).await?;
    let p = proposal.git();
    anyhow::ensure!(p.operation == "repo.commit", "wrong proposal");
    let id = inspect(
        root,
        &[
            "-c",
            "user.name=ORBIT Agent",
            "-c",
            "user.email=orbit@localhost",
            "commit-tree",
            &p.tree,
            "-p",
            &p.head,
            "-m",
            message,
        ],
        cancel,
    )
    .await?;
    anyhow::ensure!(valid_oid(&id), "invalid commit");
    inspect(
        root,
        &[
            "update-ref",
            &format!("refs/heads/{}", p.branch),
            &id,
            &p.head,
        ],
        cancel,
    )
    .await?;
    Ok(serde_json::json!({"status":"committed","commit":id,"tree":p.tree}))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::git::tests::{committed_repo, fake_connection_api, git, recording_git_host};
    fn proposal(id: uuid::Uuid) -> GitProposal {
        GitProposal {
            version: 1,
            operation: "repo.commit".into(),
            connection_id: id,
            repository: "acme/allowed".into(),
            base: "main".into(),
            base_sha: String::new(),
            branch: String::new(),
            head: String::new(),
            tree: String::new(),
            paths: vec![],
            arguments_hash: "a".repeat(64),
            policy_hash: "b".repeat(64),
            dispatched_at: chrono::Utc::now(),
        }
    }
    #[tokio::test]
    async fn staged_edits_and_replay_cannot_change_a_reviewed_commit() {
        let root = committed_repo("review");
        let cancel = CancellationToken::new();
        let mut p = proposal(uuid::Uuid::now_v7());
        let file = root.join("tracked.txt");
        std::fs::write(&file, "first").unwrap();
        snapshot(&root, &mut p, &cancel).await.unwrap();
        assert_eq!(p.paths, ["tracked.txt"]);
        assert!(!serde_json::to_string(&p).unwrap().contains("first"));
        std::fs::write(&file, "later").unwrap();
        git(&root, &["add", "."]);
        assert!(commit(&root, &p, "message", &cancel).await.is_err());
        assert_eq!(object(&root, "HEAD", &cancel).await.unwrap(), p.head);
        std::fs::write(&file, "first").unwrap();
        git(&root, &["add", "."]);
        let result = commit(&root, &p, "message", &cancel).await.unwrap();
        assert_eq!(result["tree"], p.tree);
        assert_eq!(object(&root, "HEAD^{tree}", &cancel).await.unwrap(), p.tree);
        assert!(commit(&root, &p, "message", &cancel).await.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn changed_branch_target_or_head_never_reaches_the_remote() {
        let (url, seen) = recording_git_host().await;
        let (client, id) = fake_connection_api(&url).await;
        let root = committed_repo("reviewed-push");
        let cancel = CancellationToken::new();
        let mut p = proposal(id);
        p.operation = "repo.push".into();
        p.branch = "orbit/12".into();
        git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        std::fs::write(root.join("tracked"), "change").unwrap();
        crate::git::commit(&root, "fix", &cancel).await.unwrap();
        snapshot(&root, &mut p, &cancel).await.unwrap();
        let config = serde_json::json!({"cloneBaseUrl":url,"allowedRepositories":["acme/allowed"]});
        let input = Value::Null;
        let reviewed = Proposal::V1(p.clone());
        let attempt = |branch, repo| {
            push(
                &client,
                uuid::Uuid::now_v7(),
                id,
                Some(repo),
                &input,
                &root,
                branch,
                None,
                Some((&reviewed, &config)),
                &cancel,
            )
        };
        assert!(attempt("other", "acme/allowed").await.is_err());
        assert!(attempt("orbit/12", "acme/other").await.is_err());
        let remote = tempfile::tempdir().unwrap();
        git(remote.path(), &["init", "--bare", "--quiet"]);
        // Simulate movement even after the last check. The refspec must still name
        // the approved SHA. Only this test process may push to a local fixture.
        let mut exact = push_command(&root, remote.path().to_str().unwrap(), &p.branch, &p.head);
        exact.env("GIT_ALLOW_PROTOCOL", "file");
        git(&root, &["reset", "--hard", "HEAD^"]);
        assert!(attempt("orbit/12", "acme/allowed").await.is_err());
        assert!(seen.lock().unwrap().is_empty());
        assert!(exact.output().await.unwrap().status.success());
        assert_eq!(
            object(remote.path(), "refs/heads/orbit/12", &cancel)
                .await
                .unwrap(),
            p.head
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    /// #659: the reviewer's diff comes from the reviewed objects themselves. Attributes
    /// the agent can write must not hide a file, and a credential must not travel in it.
    #[tokio::test]
    async fn evidence_shows_every_changed_file_whatever_the_repository_claims() {
        use orbit_contracts::review::*;
        use std::os::unix::fs::PermissionsExt;
        let root = committed_repo("evidence");
        let cancel = CancellationToken::new();
        let write = |name: &str, body: &[u8]| std::fs::write(root.join(name), body).unwrap();
        let commit = |message: &str| {
            git(&root, &["add", "-A"]);
            git(
                &root,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-qm",
                    message,
                ],
            );
        };
        write("kept.txt", b"one\ntwo\nthree\n");
        write("gone.txt", b"bye\n");
        write("moved.txt", b"same content\n");
        write("tool.sh", b"echo hi\n");
        write("logo.bin", &[0, 1, 2, 3]);
        commit("base");
        git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);

        write("kept.txt", b"one\n2\nthree\n");
        std::fs::remove_file(root.join("gone.txt")).unwrap();
        std::fs::rename(root.join("moved.txt"), root.join("renamed.txt")).unwrap();
        std::fs::set_permissions(root.join("tool.sh"), PermissionsExt::from_mode(0o755)).unwrap();
        write("logo.bin", &[0, 9, 9, 9]);
        // Text that the repository itself declares binary and generated.
        write(
            ".gitattributes",
            b"hidden.txt binary linguist-generated\n* -diff\n",
        );
        write("hidden.txt", b"quietly added\n");
        write("token.txt", b"key = tok-1234567890\n");
        write("huge.txt", "x\n".repeat(600_000).as_bytes());
        write(
            "wide.txt",
            "long line of ordinary text\n".repeat(5_000).as_bytes(),
        );
        std::os::unix::fs::symlink("kept.txt", root.join("link")).unwrap();
        commit("change");

        let mut p = proposal(uuid::Uuid::now_v7());
        p.operation = "repo.push".into();
        p.branch = "orbit/1".into();
        snapshot(&root, &mut p, &cancel).await.unwrap();
        let secrets = ["tok-1234567890".to_string(), "short".to_string()];
        let evidence = evidence(&root, &p, &secrets, &cancel).await.unwrap();
        assert!(evidence.valid_for(&p));
        assert_eq!(
            (evidence.base.as_str(), evidence.target.as_str()),
            (p.base_sha.as_str(), p.head.as_str())
        );
        let mut listed: Vec<&str> = evidence.files.iter().map(|f| f.path.as_str()).collect();
        listed.sort_unstable();
        let mut expected: Vec<&str> = p.paths.iter().map(String::as_str).collect();
        expected.sort_unstable();
        assert_eq!(listed, expected);
        let file = |name: &str| evidence.files.iter().find(|f| f.path == name).unwrap();

        let kept = file("kept.txt");
        assert_eq!(
            (kept.change, kept.additions, kept.deletions),
            (FileChange::Modified, Some(1), Some(1))
        );
        assert_eq!(
            kept.patch.as_deref(),
            Some("@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n")
        );
        let gone = file("gone.txt");
        assert_eq!(
            (gone.change, gone.deletions, gone.new_id.as_ref()),
            (FileChange::Deleted, Some(1), None)
        );
        // A rename is a removal and an addition; the addition names its source.
        assert_eq!(file("moved.txt").change, FileChange::Deleted);
        let renamed = file("renamed.txt");
        assert_eq!(
            (renamed.change, renamed.same_content_as.as_deref()),
            (FileChange::Added, Some("moved.txt"))
        );
        // A mode change alone is listed, complete, with an empty patch.
        let tool = file("tool.sh");
        assert_eq!(
            (tool.old_mode.as_deref(), tool.new_mode.as_deref()),
            (Some("100644"), Some("100755"))
        );
        assert_eq!(tool.patch.as_deref(), Some(""));
        assert!(tool.complete());
        let logo = file("logo.bin");
        assert_eq!(
            (logo.kind, logo.withheld, logo.additions),
            (FileKind::Binary, Some(Withheld::Binary), None)
        );
        assert!(!logo.complete());
        // `binary`, `-diff` and `linguist-generated` do not hide text.
        let hidden = file("hidden.txt");
        assert_eq!(hidden.kind, FileKind::Text);
        assert_eq!(
            hidden.patch.as_deref(),
            Some("@@ -0,0 +1 @@\n+quietly added\n")
        );
        let token = file("token.txt");
        assert!(token.redacted && !token.complete());
        assert_eq!(
            token.patch.as_deref(),
            Some(&*format!("@@ -0,0 +1 @@\n+key = {REDACTION_MARK}\n"))
        );
        assert!(!serde_json::to_string(&evidence)
            .unwrap()
            .contains("tok-1234567890"));
        let huge = file("huge.txt");
        assert_eq!(
            (huge.kind, huge.withheld, huge.new_bytes),
            (FileKind::Unread, Some(Withheld::TooLarge), Some(1_200_000))
        );
        // Read and counted, but its patch is over the per-file limit.
        let wide = file("wide.txt");
        assert_eq!(
            (wide.withheld, wide.additions),
            (Some(Withheld::TooLarge), Some(5_000))
        );
        assert!(wide.patch.is_none());
        let link = file("link");
        assert_eq!(
            (link.kind, link.new_mode.as_deref()),
            (FileKind::Symlink, Some("120000"))
        );
        assert!(!evidence.complete());

        // A staged, uncommitted change is reviewed by its tree; a submodule pointer that
        // becomes a file is listed but its content is not shown, so it is not complete.
        git(
            &root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{},dep", p.head),
            ],
        );
        git(
            &root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "pointer",
            ],
        );
        git(&root, &["rm", "-q", "--cached", "dep"]);
        write("dep", b"now a file\n");
        write("kept.txt", b"one\n2\nthree\nfour\n");
        let mut staged = proposal(uuid::Uuid::now_v7());
        snapshot(&root, &mut staged, &cancel).await.unwrap();
        let shown = super::evidence(&root, &staged, &[], &cancel).await.unwrap();
        assert_eq!(
            (shown.base.as_str(), shown.target.as_str()),
            (staged.head.as_str(), staged.tree.as_str())
        );
        assert_ne!(staged.tree, staged.head);
        let of = |name: &str| shown.files.iter().find(|f| f.path == name).unwrap();
        assert_eq!(
            of("kept.txt").patch.as_deref(),
            Some("@@ -1,3 +1,4 @@\n one\n 2\n three\n+four\n")
        );
        let dep = of("dep");
        assert_eq!(
            (dep.kind, dep.old_mode.as_deref(), dep.new_mode.as_deref()),
            (FileKind::Submodule, Some("160000"), Some("100644"))
        );
        assert!(dep.patch.is_none() && !dep.complete());

        // Evidence built for one proposal is not evidence for another.
        let mut other = p.clone();
        other.branch = "orbit/2".into();
        assert!(!evidence.valid_for(&other));
        // Objects that are not in this checkout give no evidence at all.
        let mut absent = p.clone();
        absent.base_sha = "a".repeat(40);
        assert!(super::evidence(&root, &absent, &[], &cancel).await.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
