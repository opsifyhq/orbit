//! Git plumbing for a human-reviewed object, separate from ordinary auto-mode writes.
use super::*;
use orbit_contracts::proposal::{branch_name, valid_oid, GitProposal, Proposal, DELIVER};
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
            &[
                "symbolic-ref",
                "--quiet",
                "--short",
                "refs/remotes/origin/HEAD",
            ],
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

/// Whether HEAD is a commit made in this checkout: none of the commits that the clone
/// brought along. Asked of every remote branch, because a shallow clone of another branch
/// does not hold the base. False when it cannot be read.
pub(crate) async fn has_own_commit(root: &Path, cancel: &CancellationToken) -> bool {
    let read = async {
        ensure_safe_repo_config(root, cancel).await?;
        let head = object(root, "HEAD", cancel).await?;
        let args = ["for-each-ref", "--format=%(objectname)", "refs/remotes"];
        let cloned = inspect(root, &args, cancel).await?;
        anyhow::Ok(!cloned.trim().is_empty() && !cloned.lines().any(|sha| sha == head))
    };
    read.await.unwrap_or(false)
}

/// The files that differ between two trees. A push and a combined delivery of one commit
/// must list the same ones.
async fn changed_paths(
    root: &Path,
    base: &str,
    tree: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<Vec<String>> {
    let paths = inspect(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-only",
            "-z",
            base,
            tree,
            "--",
        ],
        cancel,
    )
    .await?;
    Ok(paths.split_terminator('\0').map(String::from).collect())
}

pub(crate) async fn snapshot<P: Reviewed>(
    root: &Path,
    harness_dir: &Path,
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
        stage_workspace_changes(root, harness_dir, cancel).await?;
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
    p.paths = changed_paths(root, &base, &tree, cancel).await?;
    p.base_sha = base;
    p.head = head;
    p.tree = tree;
    anyhow::ensure!(
        proposal.sound(),
        "invalid or oversized change, or no changes to commit"
    );
    Ok(())
}

/// What a combined delivery ([`DELIVER`]) would push: the staged workspace as one
/// commit on top of HEAD, built as an object without moving any ref. The same tree,
/// parent, message and dispatch give the same commit, so a repeated call proposes the
/// same change. Everything else is what a push of that commit is reviewed by.
pub(crate) async fn snapshot_delivery<P: Reviewed>(
    root: &Path,
    harness_dir: &Path,
    proposal: &mut P,
    message: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    ensure_safe_repo_config(root, cancel).await?;
    let p = proposal.git_mut();
    anyhow::ensure!(
        p.operation == DELIVER && !message.trim().is_empty(),
        "wrong proposal"
    );
    let parent = object(root, "HEAD", cancel).await?;
    stage_workspace_changes(root, harness_dir, cancel).await?;
    let tree = inspect(root, &["write-tree"], cancel).await?;
    anyhow::ensure!(
        tree != object(root, "HEAD^{tree}", cancel).await?,
        "no changes to commit"
    );
    // Git's own date format: seconds and a zone. The dispatch time, not the clock.
    let date = format!("{} +0000", p.dispatched_at.timestamp());
    let mut cmd = git_command(root);
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .args(["-c", "user.name=ORBIT Agent"])
        .args(["-c", "user.email=orbit@localhost"])
        .args(["commit-tree", &tree, "-p", &parent, "-m", message]);
    let output = run_git(cmd, cancel, GIT_LOCAL_TIMEOUT, "review").await?;
    let head = String::from_utf8(output.stdout)?.trim().to_owned();
    anyhow::ensure!(
        output.status.success() && valid_oid(&head),
        "invalid commit"
    );
    let base = object(
        root,
        &format!("refs/remotes/origin/{}^{{commit}}", p.base),
        cancel,
    )
    .await?;
    p.paths = changed_paths(root, &base, &tree, cancel).await?;
    p.base_sha = base;
    p.head = head;
    p.tree = tree;
    anyhow::ensure!(proposal.sound(), "invalid or oversized change");
    Ok(())
}

/// Before the approval of a combined delivery is spent and before its commit becomes
/// HEAD: the checkout still gives exactly the reviewed commit.
pub(crate) async fn recheck_delivery<P: Reviewed>(
    root: &Path,
    harness_dir: &Path,
    p: &P,
    message: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    let mut current = p.clone();
    snapshot_delivery(root, harness_dir, &mut current, message, cancel).await?;
    anyhow::ensure!(p.sound() && current == *p, "reviewed change is stale");
    Ok(())
}

/// Make the reviewed commit of a combined delivery the head of the checkout. HEAD
/// moves from the commit's parent to it, compare-and-swap, and only while the staged
/// workspace is still the reviewed tree. A push of this proposal then passes
/// [`recheck`] like any reviewed push.
pub(crate) async fn adopt<P: Reviewed>(
    root: &Path,
    harness_dir: &Path,
    proposal: &P,
    message: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    recheck_delivery(root, harness_dir, proposal, message, cancel).await?;
    let p = proposal.git();
    let parent = object(root, &format!("{}^", p.head), cancel).await?;
    inspect(root, &["update-ref", "HEAD", &p.head, &parent], cancel).await?;
    Ok(serde_json::json!({"status":"committed","commit":p.head,"tree":p.tree}))
}

pub(crate) async fn recheck<P: Reviewed>(
    root: &Path,
    harness_dir: &Path,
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
    snapshot(root, harness_dir, &mut current, cancel).await?;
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

/// One interactive `git cat-file` process of a checkout: an object id in, its answer
/// out. Ended with the value (`kill_on_drop`).
struct CatFile {
    _child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::io::BufReader<tokio::process::ChildStdout>,
}

impl CatFile {
    fn start(root: &Path, mode: &str) -> anyhow::Result<Self> {
        let mut cmd = git_command(root);
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["cat-file", mode])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("no stdout"))?;
        Ok(Self {
            _child: child,
            stdin,
            stdout: tokio::io::BufReader::new(stdout),
        })
    }

    /// Ask for blob `id`. Git answers `<id> blob <size>` (a missing object or another
    /// type is an error); `--batch` then sends the content.
    async fn ask(&mut self, id: &str) -> anyhow::Result<u64> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        self.stdin.write_all(format!("{id}\n").as_bytes()).await?;
        self.stdin.flush().await?;
        let mut line = String::new();
        (&mut self.stdout).take(256).read_line(&mut line).await?;
        let fields: Vec<&str> = line.trim_end_matches('\n').split(' ').collect();
        match fields.as_slice() {
            [oid, "blob", size] if *oid == id => Ok(size.parse()?),
            _ => anyhow::bail!("Git change cannot be read completely"),
        }
    }
}

/// The blobs of one review, read through one `--batch-check` process for sizes and one
/// `--batch` process for contents, instead of two git processes per side of every file.
struct Blobs<'a> {
    root: &'a Path,
    cancel: &'a CancellationToken,
    sizes: Option<CatFile>,
    contents: Option<CatFile>,
}

impl<'a> Blobs<'a> {
    fn new(root: &'a Path, cancel: &'a CancellationToken) -> Self {
        Self {
            root,
            cancel,
            sizes: None,
            contents: None,
        }
    }

    /// One side of a changed file, read from the object store and classified by its bytes.
    async fn side(&mut self, mode: &str, id: &str) -> anyhow::Result<(Side, Option<u64>)> {
        use orbit_contracts::review::MAX_BLOB_BYTES;
        use tokio::io::AsyncReadExt;
        if mode == "000000" {
            return Ok((Side::Absent, None));
        }
        if mode == "160000" {
            return Ok((Side::Module, None));
        }
        anyhow::ensure!(valid_oid(id), "unsupported object identity");
        let (root, cancel) = (self.root, self.cancel);
        let sizes = match &mut self.sizes {
            Some(process) => process,
            empty => empty.insert(CatFile::start(root, "--batch-check")?),
        };
        let size = bounded(cancel, sizes.ask(id)).await?;
        if size > MAX_BLOB_BYTES {
            return Ok((Side::Large, Some(size)));
        }
        let contents = match &mut self.contents {
            Some(process) => process,
            empty => empty.insert(CatFile::start(root, "--batch")?),
        };
        let bytes = bounded(cancel, async {
            anyhow::ensure!(
                contents.ask(id).await? == size,
                "Git change cannot be read completely"
            );
            // The content and the newline that ends every answer.
            let mut bytes = vec![0; size as usize + 1];
            contents.stdout.read_exact(&mut bytes).await?;
            anyhow::ensure!(
                bytes.pop() == Some(b'\n'),
                "Git change cannot be read completely"
            );
            Ok(bytes)
        })
        .await?;
        // The content decides, not `.gitattributes`: the agent can write that file.
        let content = match String::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => Side::Text(text),
            _ => Side::Binary,
        };
        Ok((content, Some(size)))
    }
}

/// `work` bounded like any local git call: by the local timeout and the run's
/// cancellation.
async fn bounded<T>(
    cancel: &CancellationToken,
    work: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(GitAbort::Cancelled.into()),
        result = tokio::time::timeout(GIT_LOCAL_TIMEOUT, work) => match result {
            Ok(result) => result,
            Err(_) => Err(GitAbort::TimedOut { op: "review", seconds: GIT_LOCAL_TIMEOUT.as_secs() }.into()),
        },
    }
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
    let mut blobs = Blobs::new(root, cancel);
    for (old_mode, new_mode, old_id, new_id, path) in entries {
        let (old, old_bytes) = blobs.side(&old_mode, &old_id).await?;
        let (new, new_bytes) = blobs.side(&new_mode, &new_id).await?;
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
    harness_dir: &Path,
    proposal: &P,
    message: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    recheck(root, harness_dir, proposal, cancel).await?;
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
        snapshot(&root, &root, &mut p, &cancel).await.unwrap();
        assert_eq!(p.paths, ["tracked.txt"]);
        assert!(!serde_json::to_string(&p).unwrap().contains("first"));
        std::fs::write(&file, "later").unwrap();
        git(&root, &["add", "."]);
        assert!(commit(&root, &root, &p, "message", &cancel).await.is_err());
        assert_eq!(object(&root, "HEAD", &cancel).await.unwrap(), p.head);
        std::fs::write(&file, "first").unwrap();
        git(&root, &["add", "."]);
        let result = commit(&root, &root, &p, "message", &cancel).await.unwrap();
        assert_eq!(result["tree"], p.tree);
        assert_eq!(object(&root, "HEAD^{tree}", &cancel).await.unwrap(), p.tree);
        assert!(commit(&root, &root, &p, "message", &cancel).await.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    /// #672: the commit of a combined delivery is named before any ref moves, is the
    /// same for the same change, is compared with the base as everything a push would
    /// publish, and becomes HEAD only while the workspace is still the reviewed one.
    #[tokio::test]
    async fn a_delivery_commit_is_named_first_and_made_only_as_named() {
        let root = committed_repo("delivery");
        let cancel = CancellationToken::new();
        let head = || object(&root, "HEAD", &cancel);
        git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        // An earlier commit that was never pushed, on a local branch of another name
        // than the one the delivery pushes to.
        git(&root, &["checkout", "--quiet", "-b", "work"]);
        std::fs::write(root.join("earlier"), "earlier").unwrap();
        crate::git::commit(&root, &root, "earlier", &cancel)
            .await
            .unwrap();
        let parent = head().await.unwrap();
        let file = root.join("tracked.txt");
        std::fs::write(&file, "first").unwrap();
        let mut p = proposal(uuid::Uuid::now_v7());
        p.operation = DELIVER.into();
        p.branch = "orbit/12".into();
        snapshot_delivery(&root, &root, &mut p, "message", &cancel)
            .await
            .unwrap();
        assert_eq!(head().await.unwrap(), parent, "no ref moved");
        assert_eq!(p.paths, ["earlier", "tracked.txt"]);
        let first_parent = format!("{}^", p.head);
        let parent_of = object(&root, &first_parent, &cancel);
        assert_eq!(parent_of.await.unwrap(), parent);
        // The same change is the same commit; another message is another commit.
        let mut again = p.clone();
        snapshot_delivery(&root, &root, &mut again, "message", &cancel)
            .await
            .unwrap();
        assert_eq!(again, p);
        snapshot_delivery(&root, &root, &mut again, "other", &cancel)
            .await
            .unwrap();
        assert_ne!(again.head, p.head);
        // A push of it is not reviewable before it is HEAD.
        assert!(recheck(&root, &root, &p, &cancel).await.is_err());

        // A later edit, or another message, is not the reviewed commit.
        std::fs::write(&file, "later").unwrap();
        assert!(adopt(&root, &root, &p, "message", &cancel).await.is_err());
        std::fs::write(&file, "first").unwrap();
        assert!(adopt(&root, &root, &p, "other", &cancel).await.is_err());
        assert_eq!(head().await.unwrap(), parent);

        let made = adopt(&root, &root, &p, "message", &cancel).await.unwrap();
        assert_eq!(made["commit"], p.head.as_str());
        let branch = object(&root, "refs/heads/work", &cancel);
        assert_eq!(branch.await.unwrap(), p.head);
        // Now it is reviewed like any push of that commit, and it cannot be made twice.
        recheck(&root, &root, &p, &cancel).await.unwrap();
        assert!(adopt(&root, &root, &p, "message", &cancel).await.is_err());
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
        crate::git::commit(&root, &root, "fix", &cancel)
            .await
            .unwrap();
        snapshot(&root, &root, &mut p, &cancel).await.unwrap();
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
    /// Blobs come from two long-lived `cat-file` processes, in any order and any number
    /// of times. A missing object or one that is not a blob is an error, and nothing
    /// after it is misread.
    #[tokio::test]
    async fn blobs_are_read_by_id_and_anything_else_is_refused() {
        let root = committed_repo("blobs");
        let cancel = CancellationToken::new();
        std::fs::write(root.join("a.txt"), "alpha\n").unwrap();
        std::fs::write(root.join("b.bin"), [0u8, 1, 2]).unwrap();
        git(&root, &["add", "-A"]);
        let text = |output: std::process::Output| {
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        let id = |path: &str| text(git(&root, &["rev-parse", &format!(":{path}")]));
        let (a, b) = (id("a.txt"), id("b.bin"));
        let mut blobs = Blobs::new(&root, &cancel);
        for _ in 0..2 {
            let (side, size) = blobs.side("100644", &a).await.unwrap();
            assert!(matches!(side, Side::Text(ref text) if text == "alpha\n"));
            assert_eq!(size, Some(6));
            let (side, size) = blobs.side("100644", &b).await.unwrap();
            assert!(matches!(side, Side::Binary));
            assert_eq!(size, Some(3));
        }
        let tree = text(git(&root, &["write-tree"]));
        assert!(blobs.side("100644", &tree).await.is_err());
        let mut blobs = Blobs::new(&root, &cancel);
        assert!(blobs.side("100644", &"0".repeat(39)).await.is_err());
        assert!(blobs.side("100644", &"1".repeat(40)).await.is_err());
        assert!(matches!(
            blobs.side("000000", &"0".repeat(40)).await.unwrap(),
            (Side::Absent, None)
        ));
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
        snapshot(&root, &root, &mut p, &cancel).await.unwrap();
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
        snapshot(&root, &root, &mut staged, &cancel).await.unwrap();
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
