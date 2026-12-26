//! Worker contracts shared by the worker, the launcher and the API: the connectors the
//! tool broker serves, what keeps a worker from guaranteeing broker-only access to a code
//! host (isolation findings, #703), and why a worker container stopped.
//!
//! These values are deliberately non-secret: a finding names a place, never a value, and
//! a termination carries pod/container name, restart count, exit code and termination
//! time. Container env, command lines and logs never belong here.

use serde::{Deserialize, Serialize};

/// Connector kinds the worker tool broker can serve. Workers advertise this list on
/// heartbeat and claim, and the API only gives them executions whose agent bindings are
/// covered. Adding a broker client means adding its slug here. `mock` is the local demo
/// target: notes the worker keeps in memory, with no service behind them.
pub const BROKER_CONNECTORS: &[&str] = &[
    "github",
    "gitlab",
    "kubernetes",
    "x",
    "s3",
    "exchange",
    "mock",
];

/// Header a worker started for one execution sends when it fetches that execution's
/// context: its guarantees as compact JSON (ADR 0020, #703). Such a worker never
/// sends a claim, where the declaration travels otherwise.
pub const WORKER_GUARANTEES_HEADER: &str = "x-orbit-worker-guarantees";

/// What keeps a worker from guaranteeing broker-only access (#703): the kinds of
/// place it found a code-host credential its harness could reach without the broker,
/// and `harness_instances` for a worker that keeps long-running harness instances,
/// which are started once and not given a run's Git settings. The names are the wire
/// format.
pub const ISOLATION_FINDING_KINDS: &[&str] = &[
    "environment",
    "netrc",
    "git_credentials",
    "ssh_key",
    "gh_login",
    "glab_login",
    "harness_instances",
    // An operating system keychain the harness could read, or one the worker could
    // not rule out (#703).
    "os_keychain",
];

pub const MAX_ISOLATION_FINDINGS: usize = 32;

/// One place where the worker found a code-host credential that its harness could
/// use without the broker. It names the place, never a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IsolationFinding {
    /// `environment`, `netrc`, `git_credentials`, `ssh_key`, `gh_login`, `glab_login`,
    /// `harness_instances` or `os_keychain`.
    pub kind: String,
    /// The code hosts it reaches (`github`, `gitlab`).
    pub code_hosts: Vec<String>,
    /// A variable name, or a path below the worker's home directory written with `~`.
    pub location: String,
}

/// What the API keeps of a worker's findings: known kinds and code hosts, a short
/// printable location, at most [`MAX_ISOLATION_FINDINGS`]. The report is the
/// worker's own and is shown to operators, so it is bounded like any other input.
pub fn sanitize_isolation(findings: &[IsolationFinding]) -> Vec<IsolationFinding> {
    findings
        .iter()
        .filter(|finding| ISOLATION_FINDING_KINDS.contains(&finding.kind.as_str()))
        .filter_map(|finding| {
            let code_hosts: Vec<String> = orbit_domain::work::CodeHostKind::ALL
                .into_iter()
                .map(|host| host.as_str().to_owned())
                .filter(|host| finding.code_hosts.contains(host))
                .collect();
            let location = finding.location.trim();
            let printable = !location.is_empty()
                && location.chars().count() <= 200
                && location.chars().all(|c| !c.is_control());
            (printable && !code_hosts.is_empty()).then(|| IsolationFinding {
                kind: finding.kind.clone(),
                code_hosts,
                location: location.to_owned(),
            })
        })
        .take(MAX_ISOLATION_FINDINGS)
        .collect()
}

/// How the worker must run an attempt that is held to a completion policy (#703).
/// Absent for work without one, which runs as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrokerOnly {
    pub code_host: orbit_domain::work::CodeHostKind,
    pub profile: orbit_domain::guarantees::ExecutionProfile,
}

/// Why a worker container stopped while work might still have been in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkerTerminationReason {
    /// The kubelet or Docker reported an OOM kill (never inferred from exit code 137).
    WorkerOom,
    /// Kubernetes evicted the pod (node pressure, drain or preemption).
    WorkerEvicted,
    /// The container exited non-zero for a reason the driver could identify.
    WorkerExited,
    /// The node/pod disappeared or the cause could not be determined.
    WorkerLost,
    /// The container never started (image pull or container config error with no earlier
    /// termination). Nothing ran, so the work may be retried.
    WorkerDidNotStart,
}

impl WorkerTerminationReason {
    pub const ALL: &'static [&'static str] = &[
        "worker_oom",
        "worker_evicted",
        "worker_exited",
        "worker_lost",
        "worker_did_not_start",
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkerOom => "worker_oom",
            Self::WorkerEvicted => "worker_evicted",
            Self::WorkerExited => "worker_exited",
            Self::WorkerLost => "worker_lost",
            Self::WorkerDidNotStart => "worker_did_not_start",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "worker_oom" => Some(Self::WorkerOom),
            "worker_evicted" => Some(Self::WorkerEvicted),
            "worker_exited" => Some(Self::WorkerExited),
            "worker_lost" => Some(Self::WorkerLost),
            "worker_did_not_start" => Some(Self::WorkerDidNotStart),
            _ => None,
        }
    }

    /// Audit action recorded when this reason ends work.
    pub fn audit_action(self) -> &'static str {
        match self {
            Self::WorkerOom => "worker.oom_killed",
            Self::WorkerEvicted => "worker.evicted",
            Self::WorkerExited => "worker.exited",
            Self::WorkerLost => "execution.worker_lost",
            Self::WorkerDidNotStart => "worker.did_not_start",
        }
    }

    /// Whether work on a worker that ended this way may have had side effects, so the team
    /// run must end without an automatic retry. A container that never started ran nothing.
    pub fn ends_without_retry(self) -> bool {
        !matches!(self, Self::WorkerDidNotStart)
    }
}

/// Structured, non-secret termination information reported by the launcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerTermination {
    pub reason: WorkerTerminationReason,
    /// Pod name on Kubernetes, container name on Docker.
    pub worker_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_count: Option<i64>,
    /// RFC 3339 time reported by the runtime, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// Short driver reason/message (e.g. `OOMKilled`, `Evicted`), never container env.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl WorkerTermination {
    pub fn new(reason: WorkerTerminationReason, worker_name: impl Into<String>) -> Self {
        Self {
            reason,
            worker_name: worker_name.into(),
            restart_count: None,
            terminated_at: None,
            exit_code: None,
            detail: None,
        }
    }

    /// User-facing sentence for execution/team error displays.
    pub fn message(&self) -> String {
        let identity = format!("worker/pod '{}'", self.worker_name);
        let mut message = match self.reason {
            WorkerTerminationReason::WorkerOom => {
                format!("{identity} was OOMKilled; increase the worker profile memory limit")
            }
            WorkerTerminationReason::WorkerEvicted => {
                format!("{identity} was evicted by the cluster; check node pressure or drains")
            }
            WorkerTerminationReason::WorkerExited => match self.exit_code {
                Some(code) => format!("{identity} exited with code {code}"),
                None => format!("{identity} exited unexpectedly"),
            },
            WorkerTerminationReason::WorkerLost => {
                format!("{identity} was lost; the run outcome is unknown")
            }
            WorkerTerminationReason::WorkerDidNotStart => {
                format!("{identity} never started its container, so nothing ran")
            }
        };
        if let Some(detail) = self.detail.as_deref().filter(|value| !value.is_empty()) {
            message.push_str(&format!(" ({detail})"));
        }
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_connectors_are_lowercase_slugs() {
        for connector in BROKER_CONNECTORS {
            assert!(!connector.is_empty());
            assert!(connector
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        }
    }

    #[test]
    fn reasons_round_trip_as_stable_codes() {
        for code in WorkerTerminationReason::ALL {
            let reason = WorkerTerminationReason::parse(code).expect(code);
            assert_eq!(reason.as_str(), *code);
        }
        assert!(WorkerTerminationReason::parse("oom").is_none());
    }

    #[test]
    fn only_a_worker_that_never_started_allows_a_retry() {
        for code in WorkerTerminationReason::ALL {
            let reason = WorkerTerminationReason::parse(code).unwrap();
            assert_eq!(
                reason.ends_without_retry(),
                reason != WorkerTerminationReason::WorkerDidNotStart,
                "{code}"
            );
        }
    }

    #[test]
    fn termination_json_is_camel_case_and_has_no_env() {
        let termination = WorkerTermination {
            reason: WorkerTerminationReason::WorkerOom,
            worker_name: "orbit-worker-1".into(),
            restart_count: Some(2),
            terminated_at: Some("2026-11-23T10:00:00Z".into()),
            exit_code: Some(137),
            detail: Some("OOMKilled".into()),
        };
        let value = serde_json::to_value(&termination).unwrap();
        assert_eq!(value["reason"], "worker_oom");
        assert_eq!(value["workerName"], "orbit-worker-1");
        assert_eq!(value["restartCount"], 2);
        assert_eq!(value["terminatedAt"], "2026-11-23T10:00:00Z");
        assert_eq!(value["exitCode"], 137);
        let rendered = value.to_string();
        assert!(!rendered.contains("ORBIT_WORKER_TOKEN"));
    }
}

#[cfg(test)]
mod isolation_tests {
    use super::*;

    #[test]
    fn findings_are_bounded_and_name_no_unknown_kind_or_host() {
        let finding = |kind: &str, hosts: &[&str], location: &str| IsolationFinding {
            kind: kind.into(),
            code_hosts: hosts.iter().map(|h| h.to_string()).collect(),
            location: location.into(),
        };
        let kept = sanitize_isolation(&[
            finding("netrc", &["gitlab", "github", "forgejo"], " ~/.netrc "),
            finding("keychain", &["github"], "login"),
            finding("ssh_key", &["forgejo"], "~/.ssh/id_ed25519"),
            finding("environment", &["github"], "GH_TOKEN\n"),
            finding("environment", &["github"], "GH\u{7}TOKEN"),
            finding("gh_login", &["github"], &"x".repeat(201)),
        ]);
        assert_eq!(
            kept,
            vec![
                finding("netrc", &["github", "gitlab"], "~/.netrc"),
                finding("environment", &["github"], "GH_TOKEN"),
            ]
        );
        let many: Vec<_> = (0..40)
            .map(|n| finding("ssh_key", &["github"], &format!("~/.ssh/key{n}")))
            .collect();
        assert_eq!(sanitize_isolation(&many).len(), MAX_ISOLATION_FINDINGS);
    }

    #[test]
    fn the_broker_only_field_names_host_and_profile() {
        let value = serde_json::json!({"codeHost": "gitlab", "profile": "issue_read"});
        let parsed: BrokerOnly = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(parsed.code_host, orbit_domain::work::CodeHostKind::Gitlab);
        assert!(!parsed.profile.may_write());
        assert_eq!(serde_json::to_value(parsed).unwrap(), value);
    }
}
