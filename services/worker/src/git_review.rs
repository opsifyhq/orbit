//! Git plumbing for a human-reviewed object, separate from ordinary auto-mode writes.
use super::*;
use orbit_contracts::proposal::{branch_name, valid_oid, GitProposal};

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

pub(crate) async fn snapshot(
    root: &Path,
    p: &mut GitProposal,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    ensure_safe_repo_config(root, cancel).await?;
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
        p.valid(),
        "invalid or oversized change, or no changes to commit"
    );
    Ok(())
}

pub(crate) async fn recheck(
    root: &Path,
    p: &GitProposal,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    ensure_safe_repo_config(root, cancel).await?;
    anyhow::ensure!(
        p.valid()
            && object(root, "HEAD", cancel).await? == p.head
            && inspect(root, &["write-tree"], cancel).await? == p.tree,
        "HEAD or staged tree changed"
    );
    let mut current = p.clone();
    snapshot(root, &mut current, cancel).await?;
    anyhow::ensure!(current == *p, "reviewed change is stale");
    Ok(())
}

/// Create exactly the approved tree with exactly its approved parent. Compare-and-swap
/// the named ref so a changed HEAD cannot silently become the parent or destination.
pub(crate) async fn commit(
    root: &Path,
    p: &GitProposal,
    message: &str,
    cancel: &CancellationToken,
) -> anyhow::Result<Value> {
    recheck(root, p, cancel).await?;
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
                Some((&p, &config)),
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
}
