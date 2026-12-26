//! Frozen, versioned checks. A check ID never expands to caller-supplied shell text.
use chrono::{DateTime, Utc};
use orbit_domain::completion::{GithubCompletionPolicy, GithubGoal};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckPlan {
    pub repository: String,
    pub connection_id: Uuid,
    pub required: Vec<String>,
    pub baseline: bool,
}

impl CheckPlan {
    /// The plan of a version 1 run. A version 2 run (ADR 0020) gets none from here:
    /// its plan is a [`BoundCheckPlan`], and its receipts carry the attempt digest.
    pub fn from_run(input: &serde_json::Value) -> Result<Option<Self>, &'static str> {
        crate::binding::contract_version(input)?;
        let Some(snapshot) = crate::completion::GithubCompletionSnapshot::from_run_input(input)?
        else {
            return Ok(None);
        };
        let GithubCompletionPolicy::V1 {
            goal: GithubGoal::TestedPullRequest {
                required_checks, ..
            },
        } = snapshot.policy
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            repository: snapshot.repository,
            connection_id: snapshot.connection_id,
            required: required_checks,
            baseline: input
                .pointer("/definition/workSource/checkBaseline")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }))
    }
}

/// Immutable IDs. Any argv change requires a new version.
pub fn command(id: &str) -> Option<&'static [&'static str]> {
    match id {
        "node-test-v1" => Some(&["node", "--test"]),
        "cargo-test-v1" => Some(&["cargo", "test", "--locked", "--offline"]),
        "python-unittest-v1" => Some(&["python3", "-I", "-m", "unittest", "discover"]),
        _ => None,
    }
}

/// The tool a check needs on the worker, by the slug workers report (#703): the
/// program its command starts.
pub fn runtime(id: &str) -> Option<&'static str> {
    command(id).and_then(|argv| argv.first().copied())
}

/// How a worker sees whether the toolchain of a check is ready, before the check runs.
/// It runs in the same environment as the check. If the probe cannot start or exits
/// non-zero, the check reports [`ResultKind::Missing`]: an absent toolchain is never a
/// test failure and never a pass (#709).
pub fn toolchain(id: &str) -> Option<&'static [&'static str]> {
    match id {
        "node-test-v1" => Some(&["node", "--version"]),
        "cargo-test-v1" => Some(&["cargo", "--version"]),
        "python-unittest-v1" => Some(&["python3", "-I", "--version"]),
        _ => None,
    }
}

/// The whole environment of a check process besides `PATH`, `HOME` (an empty directory
/// per check) and the Rust toolchain store. A check never fetches: its fixed command
/// installs nothing, and its inputs come from the committed tree and the image. These
/// settings are a second line for tools a test starts; they are not a guarantee (npm
/// 11.21 failed `npm ci` with `ENOTCACHED` under `npm_config_offline=true`, but still
/// made one lookup and one connection to its registry first).
/// `RUSTUP_AUTO_INSTALL=0` does stop rustup from installing a toolchain (#709).
pub const CHECK_OFFLINE_ENV: [(&str, &str); 6] = [
    ("CARGO_NET_OFFLINE", "true"),
    ("RUSTUP_AUTO_INSTALL", "0"),
    ("npm_config_offline", "true"),
    ("YARN_ENABLE_NETWORK", "0"),
    ("PIP_NO_INDEX", "1"),
    ("UV_OFFLINE", "1"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Baseline,
    Final,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultKind {
    Passed,
    Failed,
    Missing,
    Skipped,
    TimedOut,
    Cancelled,
    Stale,
    Terminated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckReport {
    pub dispatched_at: DateTime<Utc>,
    pub check: String,
    pub phase: Phase,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub commit: Option<String>,
    pub tree: Option<String>,
    pub exit_code: Option<i32>,
    pub result: ResultKind,
}

impl CheckReport {
    pub fn valid_for(&self, plan: &CheckPlan) -> bool {
        self.valid(&plan.required, plan.baseline)
    }

    /// The rules of a well-formed report, the same for both contract versions: a
    /// required check, a phase the plan runs, full object ids, and a result that
    /// agrees with the process exit it claims.
    fn valid(&self, required: &[String], baseline: bool) -> bool {
        use ResultKind::*;
        let oid = |s: &String| s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit());
        if !required.contains(&self.check)
            || (self.phase == Phase::Baseline && !baseline)
            || self.finished_at < self.started_at
            || self.commit.is_some() != self.tree.is_some()
            || !self.commit.iter().chain(&self.tree).all(oid)
        {
            return false;
        }
        if command(&self.check).is_none() && self.result != Missing {
            return false;
        }
        match self.result {
            Passed => self.commit.is_some() && self.exit_code == Some(0),
            Failed => self.commit.is_some() && self.exit_code.is_some_and(|c| c > 0),
            Stale => true,
            _ => self.exit_code.is_none(),
        }
    }

    /// Commit-only v1. A new commit, even with an identical tree, needs a new check.
    pub fn proves(&self, plan: &CheckPlan, head: &str, tree: &str) -> bool {
        self.valid_for(plan)
            && self.phase == Phase::Final
            && self.result == ResultKind::Passed
            && self.commit.as_deref() == Some(head)
            && self.tree.as_deref() == Some(tree)
    }
}

/// The contract version of [`BoundCheckPlan`] and [`BoundCheckReport`].
pub const BOUND_CHECKS_VERSION: u8 = 2;

/// The check plan of a run held to a version 2 delivery binding (ADR 0020, #696).
///
/// It is read from the frozen binding only: the project as the instance names it,
/// the connection, and the required checks of the frozen goal. `attempt_digest` is
/// the binding's, so a receipt names the tenant, instance, project id, issue, goal,
/// policy and attempt it was produced for. Nothing here comes from a worker, a
/// payload or the team as it is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundCheckPlan {
    pub version: u8,
    pub attempt_digest: String,
    pub instance: orbit_domain::work::CodeHost,
    pub repository_id: u64,
    /// The project path on that instance, as resolved when the attempt started.
    pub repository: String,
    pub connection_id: Uuid,
    pub required: Vec<String>,
    /// Whether the checks also run before the harness. Read from the run's own
    /// definition snapshot (`workSource.checkBaseline`), as in version 1. It is not
    /// part of the binding's digest and does not need to be: a baseline result never
    /// proves anything, only a final one does.
    pub baseline: bool,
}

impl BoundCheckPlan {
    /// The plan of the run `run`, or `None` for a run without a binding or with a
    /// read-only goal. An invalid binding is an error, never "no plan".
    pub fn from_run(run: Uuid, input: &serde_json::Value) -> Result<Option<Self>, &'static str> {
        let Some(binding) = crate::binding::DeliveryBinding::from_run_input(run, input)? else {
            return Ok(None);
        };
        let baseline = input
            .pointer("/definition/workSource/checkBaseline")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Self::of(&binding, baseline)
    }

    /// The plan a binding gives. Refused without the repository's stable id.
    pub fn of(
        binding: &crate::binding::DeliveryBinding,
        baseline: bool,
    ) -> Result<Option<Self>, &'static str> {
        let crate::binding::Goal::TestedChange {
            required_checks, ..
        } = &binding.goal
        else {
            return Ok(None);
        };
        let repository = &binding.work.repository;
        Ok(Some(Self {
            version: BOUND_CHECKS_VERSION,
            attempt_digest: binding.attempt_digest(),
            instance: repository.instance.clone(),
            repository_id: repository
                .id
                .ok_or("a check plan needs the repository's stable id")?,
            repository: repository.path.clone(),
            connection_id: binding.connection_id,
            required: required_checks.clone(),
            baseline,
        }))
    }

    /// What the receipts prove about one delivered revision: for each required check,
    /// the newest final receipt of this attempt on exactly `head` and `tree` decides,
    /// whichever step of the run reported it. `receipts` are oldest first.
    ///
    /// This is the version 1 rule (the newest final report on the commit counts),
    /// with the tree compared as well. If that newest receipt is neither a pass nor a
    /// failure (stale, skipped, missing, timed out, cancelled, terminated), the check
    /// has no result: an older pass on the same commit is not used. A check with no
    /// result is absent from the answer. Receipts of another attempt, project or
    /// instance (another digest), of another commit or tree, and of the baseline are
    /// not looked at.
    pub fn results_on(
        &self,
        receipts: &[BoundCheckReport],
        head: &str,
        tree: &str,
    ) -> Vec<(String, bool)> {
        let of_tree = receipts
            .iter()
            .filter(|receipt| {
                receipt.valid_for(self) && receipt.report.tree.as_deref() == Some(tree)
            })
            .map(|receipt| &receipt.report);
        newest_final(of_tree, head)
            .into_iter()
            .filter_map(|report| match report.result {
                ResultKind::Passed => Some((report.check.clone(), true)),
                ResultKind::Failed => Some((report.check.clone(), false)),
                _ => None,
            })
            .collect()
    }
}

/// The report that counts for each check on `commit`: the newest final one, whatever it
/// says. `reports` are oldest first and already belong to the attempt.
pub fn newest_final<'a>(
    reports: impl DoubleEndedIterator<Item = &'a CheckReport>,
    commit: &str,
) -> Vec<&'a CheckReport> {
    let mut counted: Vec<&CheckReport> = Vec::new();
    for report in reports.rev() {
        if report.phase == Phase::Final
            && report.commit.as_deref() == Some(commit)
            && !counted.iter().any(|seen| seen.check == report.check)
        {
            counted.push(report);
        }
    }
    counted
}

/// A version 2 check receipt: the version 1 report, unchanged, with the digest of
/// the attempt it was produced for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundCheckReport {
    pub version: u8,
    pub attempt_digest: String,
    pub report: CheckReport,
}

impl BoundCheckReport {
    pub fn new(plan: &BoundCheckPlan, report: CheckReport) -> Self {
        Self {
            version: BOUND_CHECKS_VERSION,
            attempt_digest: plan.attempt_digest.clone(),
            report,
        }
    }

    /// Well-formed, and produced for the attempt of `plan`. The digest is compared
    /// with the one the control plane computed from the run; a worker cannot choose
    /// it.
    pub fn valid_for(&self, plan: &BoundCheckPlan) -> bool {
        self.version == BOUND_CHECKS_VERSION
            && plan.version == BOUND_CHECKS_VERSION
            && self.attempt_digest == plan.attempt_digest
            && self.report.valid(&plan.required, plan.baseline)
    }

    /// A passing final result of this attempt on exactly this commit and tree.
    pub fn proves(&self, plan: &BoundCheckPlan, head: &str, tree: &str) -> bool {
        self.valid_for(plan)
            && self.report.phase == Phase::Final
            && self.report.result == ResultKind::Passed
            && self.report.commit.as_deref() == Some(head)
            && self.report.tree.as_deref() == Some(tree)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_check_has_a_toolchain_probe_and_nothing_else_does() {
        for id in ["node-test-v1", "cargo-test-v1", "python-unittest-v1"] {
            let probe = toolchain(id).unwrap();
            assert_eq!(probe[0], command(id).unwrap()[0], "{id}");
        }
        assert!(toolchain("false || true").is_none());
        assert!(CHECK_OFFLINE_ENV
            .iter()
            .all(|(name, _)| *name != "PATH" && *name != "HOME"));
    }
    #[test]
    fn only_a_known_final_process_exit_on_the_same_revision_counts() {
        let mut plan = CheckPlan {
            repository: "acme/app".into(),
            connection_id: Uuid::nil(),
            required: vec!["node-test-v1".into()],
            baseline: true,
        };
        let sha = "a".repeat(40);
        let tree = "b".repeat(40);
        let mut report = CheckReport {
            dispatched_at: Utc::now(),
            check: plan.required[0].clone(),
            phase: Phase::Final,
            started_at: Utc::now(),
            finished_at: Utc::now(),
            commit: Some(sha.clone()),
            tree: Some(tree.clone()),
            exit_code: Some(0),
            result: ResultKind::Passed,
        };
        assert!(report.proves(&plan, &sha, &tree));
        assert!(!report.proves(&plan, &tree, &tree));
        assert!(!report.proves(&plan, &sha, &sha));
        report.phase = Phase::Baseline;
        assert!(!report.proves(&plan, &sha, &tree));
        report.phase = Phase::Final;
        report.exit_code = Some(1);
        assert!(!report.valid_for(&plan));
        report.exit_code = Some(0);
        report.check = "node --test || true".into();
        plan.required.push(report.check.clone());
        assert!(!report.valid_for(&plan));
    }
}
