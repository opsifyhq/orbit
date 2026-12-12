//! Run operator-selected checks against a separate export of a clean Git commit.
//! No model arguments, output text, credentials or profile environment cross this boundary.
use crate::{broker::BrokerHandle, git, runner::WorkerState};
use chrono::Utc;
use orbit_contracts::{
    checks::{command, CheckPlan, CheckReport, Phase, ResultKind},
    PauseClock,
};
use orbit_store::ExecutionRecord;
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

async fn output(mut cmd: Command) -> anyhow::Result<String> {
    let out = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    anyhow::ensure!(out.status.success(), "git inspection failed");
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn git_at(root: &Path) -> Command {
    let mut cmd = git::git_command(root);
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
        .arg("-c")
        .arg("core.autocrlf=false");
    cmd
}

/// Reconstruct the tree a broker commit would stage, without modifying its index.
/// Additional staged changes must also be absent, even when the worktree is clean.
async fn revision(root: &Path, cancel: &CancellationToken) -> anyhow::Result<(String, String)> {
    git::ensure_safe_repo_config(root, cancel).await?;
    let mut rev = git_at(root);
    rev.args(["rev-parse", "HEAD", "HEAD^{tree}"]);
    let ids = output(rev).await?;
    let (head, tree) = ids
        .split_once('\n')
        .ok_or_else(|| anyhow::anyhow!("no tree"))?;
    let mut index = git_at(root);
    index.arg("write-tree");
    anyhow::ensure!(output(index).await? == tree, "staged edits");
    let temp = tempfile::tempdir()?;
    let scratch = || {
        let mut cmd = git_at(root);
        cmd.env("GIT_INDEX_FILE", temp.path().join("index"));
        cmd
    };
    let mut read = scratch();
    read.args(["read-tree", tree]);
    output(read).await?;
    let mut add = scratch();
    git::add_workspace_args(&mut add);
    output(add).await?;
    let mut write = scratch();
    write.arg("write-tree");
    anyhow::ensure!(output(write).await? == tree, "uncommitted edits");
    Ok((head.to_owned(), tree.to_owned()))
}

async fn export(root: &Path, tree: &str, dest: &Path) -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let scratch = || {
        let mut cmd = git_at(root);
        cmd.env("GIT_INDEX_FILE", tmp.path().join("index"));
        cmd
    };
    let mut read = scratch();
    read.args(["read-tree", tree]);
    output(read).await?;
    let mut checkout = scratch();
    checkout
        .args(["checkout-index", "--all", "--prefix"])
        .arg(dest.join(""));
    output(checkout).await?;
    Ok(())
}

#[cfg(unix)]
struct ProcessGroup(i32);
#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        // SAFETY: this child was placed in its own process group at spawn.
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}

async fn process(argv: &[&str], dir: &Path) -> anyhow::Result<std::process::ExitStatus> {
    let home = tempfile::tempdir()?;
    let mut cmd = Command::new(argv[0]);
    cmd.args(&argv[1..])
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    #[cfg(unix)]
    let _group = child.id().map(|pid| ProcessGroup(pid as i32));
    Ok(child.wait().await?)
}

async fn inspect<F, Fut>(
    root: &Path,
    report: &mut CheckReport,
    cancel: &CancellationToken,
    authorize: F,
) -> ResultKind
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    use ResultKind::*;
    let Some(argv) = command(&report.check) else {
        return Missing;
    };
    let Ok((head, tree)) = revision(root, cancel).await else {
        return Stale;
    };
    report.commit = Some(head.clone());
    report.tree = Some(tree.clone());
    if !authorize(head.clone()).await {
        return Skipped;
    }
    let Ok(temp) = tempfile::tempdir() else {
        return Missing;
    };
    if export(root, &tree, temp.path()).await.is_err() {
        return Missing;
    }
    let Ok(status) = process(argv, temp.path()).await else {
        return Missing;
    };
    let code = status.code();
    let current = revision(root, cancel).await.ok();
    report.exit_code = code;
    if current != Some((head, tree)) {
        return Stale;
    }
    match code {
        Some(0) => Passed,
        Some(_) => Failed,
        None => Terminated,
    }
}

async fn bounded(
    cancel: &CancellationToken,
    deadline: impl std::future::Future<Output = ()>,
    work: impl std::future::Future<Output = ResultKind>,
) -> ResultKind {
    tokio::select! {
        biased;
        _=cancel.cancelled()=>ResultKind::Cancelled,
        _=deadline=>ResultKind::TimedOut,
        result=work=>result,
    }
}

pub struct Checks<'a> {
    pub state: &'a WorkerState,
    pub execution: &'a ExecutionRecord,
    pub broker: Option<&'a BrokerHandle>,
    pub plan: Option<&'a CheckPlan>,
    pub root: &'a Path,
    pub checkout: Option<uuid::Uuid>,
    pub cancel: &'a CancellationToken,
    pub pause: &'a PauseClock,
    pub started: Instant,
}

impl Checks<'_> {
    pub fn remaining(&self) -> Duration {
        self.pause.remaining_from(
            self.started,
            Duration::from_secs(self.execution.timeout_seconds.max(1) as u64),
        )
    }

    pub async fn run(&self, phase: Phase, eligible: bool) -> anyhow::Result<()> {
        use ResultKind::*;
        let Some(plan) = self.plan else { return Ok(()) };
        if phase == Phase::Baseline && !plan.baseline {
            return Ok(());
        }
        let specs = git::repo_specs(&self.execution.input);
        let matched = specs
            .iter()
            .filter(|s| {
                s.repository.eq_ignore_ascii_case(&plan.repository)
                    && s.connection_id.or(self.checkout) == Some(plan.connection_id)
            })
            .collect::<Vec<_>>();
        let root = match matched.as_slice() {
            [spec] => Some(git::repo_directory(self.root, spec, specs.len() == 1)),
            [] if specs.is_empty()
                && self.checkout == Some(plan.connection_id)
                && self
                    .execution
                    .input
                    .pointer("/payload/repository")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(&plan.repository)) =>
            {
                Some(self.root.to_owned())
            }
            _ => None,
        };
        let dispatched_at = self
            .execution
            .started_at
            .ok_or_else(|| anyhow::anyhow!("missing dispatch"))?;
        for check in &plan.required {
            let now = Utc::now();
            let mut report = CheckReport {
                dispatched_at,
                check: check.clone(),
                phase,
                started_at: now,
                finished_at: now,
                commit: None,
                tree: None,
                exit_code: None,
                result: Missing,
            };
            let remaining = self.remaining();
            report.result = match (command(check), root.as_deref(), self.broker) {
                (None, _, _) => Missing,
                _ if self.cancel.is_cancelled() => Cancelled,
                _ if remaining.is_zero() => TimedOut,
                _ if !eligible => Skipped,
                (Some(argv), Some(repo), Some(broker)) => {
                    bounded(
                        self.cancel,
                        self.pause.deadline_from(
                            self.started,
                            Duration::from_secs(self.execution.timeout_seconds.max(1) as u64),
                        ),
                        inspect(repo, &mut report, self.cancel, |sha| async move {
                            broker.allow_check(argv, &sha).await
                        }),
                    )
                    .await
                }
                _ => Skipped,
            };
            report.finished_at = Utc::now();
            self.state
                .retry
                .run("record check", || {
                    self.state.client.check_receipt(self.execution.id, &report)
                })
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ResultKind::*;
    #[tokio::test]
    async fn cancellation_and_timeout_are_distinct_even_if_the_child_would_pass() {
        let token = CancellationToken::new();
        assert_eq!(bounded(&token, async {}, async { Passed }).await, TimedOut);
        token.cancel();
        assert_eq!(bounded(&token, async {}, async { Passed }).await, Cancelled);
    }

    fn report() -> CheckReport {
        let now = Utc::now();
        CheckReport {
            check: "python-unittest-v1".into(),
            phase: Phase::Baseline,
            dispatched_at: now,
            started_at: now,
            finished_at: now,
            commit: None,
            tree: None,
            exit_code: None,
            result: Missing,
        }
    }
    fn git(root: &Path, args: &[&str]) {
        assert!(std::process::Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false"
            ])
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    #[tokio::test]
    async fn failing_baseline_fix_and_dirty_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        let file = root.join("test_example.py");
        let commit = |expected: i32| {
            std::fs::write(&file,format!("import unittest\nclass Case(unittest.TestCase):\n def test_value(self): self.assertEqual(1,{expected})\n")).unwrap();
            git(root, &["add", "."]);
            git(root, &["commit", "-qm", "fixture"]);
        };
        let cancel = CancellationToken::new();
        let yes = |_| async { true };
        commit(2);
        let mut baseline = report();
        assert_eq!(inspect(root, &mut baseline, &cancel, yes).await, Failed);
        assert_eq!(baseline.exit_code, Some(1));
        commit(1);
        let mut after = report();
        after.phase = Phase::Final;
        assert_eq!(inspect(root, &mut after, &cancel, yes).await, Passed);
        assert_eq!(after.exit_code, Some(0));
        assert_ne!(baseline.commit, after.commit);
        assert_ne!(baseline.tree, after.tree);
        assert_eq!(
            inspect(root, &mut report(), &cancel, |_| async { false }).await,
            Skipped
        );
        std::fs::write(&file, "changed").unwrap();
        assert_eq!(inspect(root, &mut report(), &cancel, yes).await, Stale);
        git(root, &["add", "."]);
        assert_eq!(inspect(root, &mut report(), &cancel, yes).await, Stale);
    }

    #[tokio::test]
    async fn quiet_commands_and_cancelled_process_groups() {
        let dir = tempfile::tempdir().unwrap();
        assert!(process(&["true"], dir.path()).await.unwrap().success());
        assert_eq!(
            process(&["false"], dir.path()).await.unwrap().code(),
            Some(1)
        );
        let mut masked = report();
        masked.check = "false || true".into();
        assert_eq!(
            inspect(
                dir.path(),
                &mut masked,
                &CancellationToken::new(),
                |_| async { true }
            )
            .await,
            Missing
        );
        let timeout = tokio::time::timeout(
            Duration::from_millis(100),
            process(
                &[
                    "python3",
                    "-c",
                    "import time; time.sleep(0.3); open('leak','w').close()",
                ],
                dir.path(),
            ),
        )
        .await;
        assert!(timeout.is_err());
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!dir.path().join("leak").exists());
    }
}
