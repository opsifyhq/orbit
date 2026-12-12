//! Run operator-selected checks against a separate export of a clean Git commit.
//! No model arguments, output text, credentials or profile environment cross this boundary.
use crate::{broker::BrokerHandle, git, runner::WorkerState};
use chrono::Utc;
use orbit_contracts::{
    checks::{
        command, BoundCheckPlan, BoundCheckReport, CheckPlan, CheckReport, Phase, ResultKind,
    },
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
    inspect_command(root, report, cancel, authorize, argv).await
}

/// [`inspect`] for a command that is already resolved. The command of a check never
/// comes from anywhere but [`command`]; tests use this to run a runtime that is not
/// installed.
async fn inspect_command<F, Fut>(
    root: &Path,
    report: &mut CheckReport,
    cancel: &CancellationToken,
    authorize: F,
    argv: &[&str],
) -> ResultKind
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    use ResultKind::*;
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

/// The check plan of an execution, in the contract version of its run. Both run the
/// same fixed commands in the same way; they differ in what a receipt is bound to.
#[derive(Clone, Copy)]
pub enum Plan<'a> {
    /// A GitHub run with a version 1 completion snapshot.
    V1(&'a CheckPlan),
    /// A run held to a version 2 delivery binding (ADR 0020): the receipt carries the
    /// digest of the attempt, which names the instance, the project and the issue.
    V2(&'a BoundCheckPlan),
}

impl<'a> Plan<'a> {
    /// The plan the control plane sent, if any. It never sends both.
    pub fn of(v1: Option<&'a CheckPlan>, v2: Option<&'a BoundCheckPlan>) -> Option<Self> {
        match (v1, v2) {
            (Some(plan), None) => Some(Self::V1(plan)),
            (None, Some(plan)) => Some(Self::V2(plan)),
            _ => None,
        }
    }

    fn repository(&self) -> &'a str {
        match self {
            Self::V1(plan) => &plan.repository,
            Self::V2(plan) => &plan.repository,
        }
    }

    fn connection_id(&self) -> uuid::Uuid {
        match self {
            Self::V1(plan) => plan.connection_id,
            Self::V2(plan) => plan.connection_id,
        }
    }

    fn required(&self) -> &'a [String] {
        match self {
            Self::V1(plan) => &plan.required,
            Self::V2(plan) => &plan.required,
        }
    }

    pub fn baseline(&self) -> bool {
        match self {
            Self::V1(plan) => plan.baseline,
            Self::V2(plan) => plan.baseline,
        }
    }
}

pub struct Checks<'a> {
    pub state: &'a WorkerState,
    pub execution: &'a ExecutionRecord,
    pub broker: Option<&'a BrokerHandle>,
    pub plan: Option<Plan<'a>>,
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
        if phase == Phase::Baseline && !plan.baseline() {
            return Ok(());
        }
        let specs = git::repo_specs(&self.execution.input);
        let matched = specs
            .iter()
            .filter(|s| {
                s.repository.eq_ignore_ascii_case(plan.repository())
                    && s.connection_id.or(self.checkout) == Some(plan.connection_id())
            })
            .collect::<Vec<_>>();
        let root = match matched.as_slice() {
            [spec] => Some(git::repo_directory(self.root, spec, specs.len() == 1)),
            [] if specs.is_empty()
                && self.checkout == Some(plan.connection_id())
                && self
                    .execution
                    .input
                    .pointer("/payload/repository")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(plan.repository())) =>
            {
                Some(self.root.to_owned())
            }
            _ => None,
        };
        let dispatched_at = self
            .execution
            .started_at
            .ok_or_else(|| anyhow::anyhow!("missing dispatch"))?;
        for check in plan.required() {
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
            match plan {
                Plan::V1(_) => {
                    self.state
                        .retry
                        .run("record check", || {
                            self.state.client.check_receipt(self.execution.id, &report)
                        })
                        .await?
                }
                Plan::V2(bound) => {
                    let receipt = BoundCheckReport::new(bound, report);
                    self.state
                        .retry
                        .run("record check", || {
                            self.state
                                .client
                                .bound_check_receipt(self.execution.id, &receipt)
                        })
                        .await?
                }
            }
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

    /// #696: the same checks, on real repositories, bound both ways. A failing
    /// baseline, the committed fix, a stale edit and the delivered commit; a missing
    /// runtime and a missing dependency; and the same commit in two projects.
    #[tokio::test]
    async fn both_bindings_prove_only_the_delivered_commit_of_their_own_project() {
        use orbit_contracts::binding::{DeliveryBinding, Goal};
        use orbit_domain::work::{CodeHost, CodeHostKind, RepositoryRef, WorkItemRef};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("api");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q"]);
        let file = root.join("test_example.py");
        let commit = |body: &str| {
            std::fs::write(&file, body).unwrap();
            git(&root, &["add", "."]);
            git(&root, &["commit", "-qm", "fixture"]);
        };
        let case = |expected: i32| {
            format!("import unittest\nclass Case(unittest.TestCase):\n def test_value(self): self.assertEqual(1,{expected})\n")
        };
        let cancel = CancellationToken::new();
        let yes = |_| async { true };
        let run = |root: &Path, phase: Phase| {
            let root = root.to_owned();
            let cancel = cancel.clone();
            async move {
                let mut report = report();
                report.phase = phase;
                report.result = inspect(&root, &mut report, &cancel, yes).await;
                report
            }
        };

        // Baseline on the broken commit, final on the fix.
        commit(&case(2));
        let baseline = run(&root, Phase::Baseline).await;
        assert_eq!((baseline.result, baseline.exit_code), (Failed, Some(1)));
        commit(&case(1));
        let fixed = run(&root, Phase::Final).await;
        assert_eq!((fixed.result, fixed.exit_code), (Passed, Some(0)));
        let (head, tree) = (fixed.commit.clone().unwrap(), fixed.tree.clone().unwrap());
        assert_ne!(baseline.commit, fixed.commit);

        // A dependency that is not installed fails the check; it is not skipped.
        commit("import unittest, orbit_missing_dependency_696\nclass Case(unittest.TestCase):\n def test_value(self): pass\n");
        let unavailable = run(&root, Phase::Final).await;
        assert_eq!(
            (unavailable.result, unavailable.exit_code),
            (Failed, Some(1))
        );
        // A runtime that is not installed gives no result at all.
        let mut missing = report();
        missing.phase = Phase::Final;
        missing.result = inspect_command(
            &root,
            &mut missing,
            &cancel,
            yes,
            &["orbit-no-such-runtime-696", "--test"],
        )
        .await;
        assert_eq!((missing.result, missing.exit_code), (Missing, None));
        // Back to the passing content, as a new commit: not the commit that was tested.
        commit(&case(1));
        let delivered_later = run(&root, Phase::Final).await;
        assert_eq!(delivered_later.result, Passed);
        let later = delivered_later.commit.clone().unwrap();
        assert_ne!(later, head);
        // An edit after the last commit: the tree is not the commit's, nothing runs.
        std::fs::write(&file, case(3)).unwrap();
        let stale = run(&root, Phase::Final).await;
        assert_eq!((stale.result, stale.exit_code), (Stale, None));
        git(&root, &["checkout", "-q", "--", "."]);

        // The same history cloned as another project: the same commit ids.
        let other = dir.path().join("web");
        assert!(std::process::Command::new("git")
            .args(["clone", "-q"])
            .arg(&root)
            .arg(&other)
            .status()
            .unwrap()
            .success());
        git(&other, &["checkout", "-q", "--detach", &head]);
        let twin = run(&other, Phase::Final).await;
        assert_eq!(
            (twin.result, twin.commit.as_deref()),
            (Passed, Some(head.as_str()))
        );

        // Version 1: bound to the dispatch by the control plane; the receipt proves a
        // commit and tree.
        let v1 = CheckPlan {
            repository: "acme/api".into(),
            connection_id: uuid::Uuid::nil(),
            required: vec!["python-unittest-v1".into()],
            baseline: true,
        };
        assert!(fixed.proves(&v1, &head, &tree));
        assert!(!fixed.proves(&v1, &later, &tree));
        for report in [&baseline, &unavailable, &missing, &stale] {
            assert!(report.valid_for(&v1), "{report:?}");
            assert!(!report.proves(&v1, report.commit.as_deref().unwrap_or(&head), &tree));
        }

        // Version 2: the receipt also names its attempt, and through it the project.
        let host =
            CodeHost::from_api_base(CodeHostKind::Gitlab, "https://gitlab.example.com/api/v4")
                .unwrap();
        let plan = |id: u64, path: &str, attempt: u128| {
            let work = WorkItemRef::new(
                uuid::Uuid::from_u128(1),
                RepositoryRef::new(host.clone(), Some(id), path).unwrap(),
                7,
            )
            .unwrap();
            let binding = DeliveryBinding::capture(
                work,
                Goal::TestedChange {
                    base_branch: "main".into(),
                    head_prefix: "orbit/".into(),
                    required_checks: vec!["python-unittest-v1".into()],
                },
                "v1",
                &"0".repeat(64),
                uuid::Uuid::from_u128(attempt),
                uuid::Uuid::from_u128(0xc1),
            )
            .unwrap();
            BoundCheckPlan::of(&binding, true).unwrap().unwrap()
        };
        let api = plan(4711, "acme/api", 1);
        let web = plan(4712, "acme/web", 1);
        let rerun = plan(4711, "acme/api", 2);
        let receipts: Vec<BoundCheckReport> = [
            &baseline,
            &fixed,
            &unavailable,
            &missing,
            &delivered_later,
            &stale,
        ]
        .into_iter()
        .map(|report| BoundCheckReport::new(&api, report.clone()))
        .collect();
        let check = "python-unittest-v1".to_string();
        // The commit that was tested and passed, and the later one that passed too.
        assert_eq!(
            api.results_on(&receipts, &head, &tree),
            [(check.clone(), true)]
        );
        assert_eq!(
            api.results_on(&receipts, &later, delivered_later.tree.as_deref().unwrap()),
            [(check.clone(), true)]
        );
        // The broken commits: a failing baseline proves nothing. On the commit with the
        // missing dependency the final check failed, and the run after it with a
        // missing runtime gave no result: the newest receipt decides, so that commit
        // has no result, and without that last run it has a failure.
        assert!(api
            .results_on(
                &receipts,
                baseline.commit.as_deref().unwrap(),
                baseline.tree.as_deref().unwrap()
            )
            .is_empty());
        assert!(api
            .results_on(
                &receipts,
                unavailable.commit.as_deref().unwrap(),
                unavailable.tree.as_deref().unwrap()
            )
            .is_empty());
        assert_eq!(
            api.results_on(
                &receipts[..3],
                unavailable.commit.as_deref().unwrap(),
                unavailable.tree.as_deref().unwrap()
            ),
            [(check.clone(), false)]
        );
        // The twin project ran the same commit and passed. That is its own receipt:
        // it proves nothing for this project, and this project's nothing for it, nor
        // for a second attempt on the same work.
        let twin_receipt = BoundCheckReport::new(&web, twin.clone());
        assert!(twin_receipt.proves(&web, &head, &tree));
        assert!(!twin_receipt.proves(&api, &head, &tree));
        assert!(api.results_on(&[twin_receipt], &head, &tree).is_empty());
        assert!(web.results_on(&receipts, &head, &tree).is_empty());
        assert!(rerun.results_on(&receipts, &head, &tree).is_empty());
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
