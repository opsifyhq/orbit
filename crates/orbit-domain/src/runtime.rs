//! What a continuous runtime is doing, as shown to people.
//!
//! The control plane stores a small lifecycle (`running`, `stopping`, `stopped`) and
//! changes it only through guarded transitions. `starting` and `degraded` are not
//! stored: they are read from facts the runtime row already holds, so they can never
//! disagree with the lifecycle or block one of its transitions.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The runtime tick advances every running runtime every few seconds. Without a tick
/// for this long, nothing is creating the runtime's next execution.
pub const RUNTIME_STALE_AFTER_SECONDS: i64 = 60;

/// What a continuous runtime is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuntimePhase {
    /// Started or restarted; its first execution since then has not been created, or
    /// its harness instance is starting.
    Starting,
    Running,
    /// Still running, but something needs attention: executions fail, the harness
    /// instance reports trouble, or the control plane does not advance the runtime.
    Degraded,
    Stopping,
    Stopped,
}

impl RuntimePhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Degraded => "degraded",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
        }
    }
}

/// How a runtime's latest execution stands, as far as the phase cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastRun {
    /// `failed` or `timed_out`: what the runtime loop counts as a failure.
    Failed,
    Succeeded,
    /// Still going, or ended without a verdict (cancelled, rejected).
    Other,
}

impl LastRun {
    pub fn from_status(status: &str) -> Self {
        match status {
            "failed" | "timed_out" => Self::Failed,
            "succeeded" => Self::Succeeded,
            _ => Self::Other,
        }
    }
}

/// The facts a runtime's phase is read from: the runtime row, and how its latest
/// execution stands.
#[derive(Debug, Clone)]
pub struct RuntimeFacts<'a> {
    /// The stored lifecycle: `running`, `stopping`, `stopped` (or `failed`).
    pub status: &'a str,
    pub now: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    /// When an operator last restarted the runtime.
    pub restarted_at: Option<DateTime<Utc>>,
    /// When the runtime's latest execution was created.
    pub last_launch_at: Option<DateTime<Utc>>,
    pub last_heartbeat_at: DateTime<Utc>,
    /// Failed executions in a row, as the runtime loop has counted them. It counts a
    /// failure when the next execution is due and clears the count when it creates the
    /// execution after a successful one, so on its own the count lags by up to an
    /// interval in both directions.
    pub consecutive_failures: i32,
    /// The latest execution. `None` when it is not known; the count then decides.
    pub last_run: Option<LastRun>,
    /// The runtime loop has counted the latest execution as a failure and is backing off.
    pub last_failure_counted: bool,
    /// The runtime loop recorded an error (`last_error`). It clears it when it creates
    /// an execution.
    pub has_last_error: bool,
    /// The state of the harness instance a worker holds for the runtime, if any.
    pub instance_state: Option<&'a str>,
}

/// The phase, and for `starting` and `degraded` the reason in one sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeCondition {
    pub phase: RuntimePhase,
    pub reason: Option<String>,
}

impl RuntimeCondition {
    fn plain(phase: RuntimePhase) -> Self {
        Self {
            phase,
            reason: None,
        }
    }

    fn because(phase: RuntimePhase, reason: impl Into<String>) -> Self {
        Self {
            phase,
            reason: Some(reason.into()),
        }
    }
}

/// Read a runtime's phase from its facts.
///
/// Order matters. A runtime nobody advances is `degraded` even when it was only just
/// started, because it will not start on its own. The latest execution is believed
/// before the failure count, which lags: a run that just failed degrades the runtime
/// before the loop has counted it, and a run that succeeded ends `degraded` before the
/// loop has cleared the count. Failing executions outweigh an instance that is
/// starting: the instance is usually starting because of them.
pub fn runtime_condition(facts: &RuntimeFacts<'_>) -> RuntimeCondition {
    match facts.status {
        "running" => {}
        "stopping" => return RuntimeCondition::plain(RuntimePhase::Stopping),
        _ => return RuntimeCondition::plain(RuntimePhase::Stopped),
    }
    let silent = (facts.now - facts.last_heartbeat_at).num_seconds();
    if silent >= RUNTIME_STALE_AFTER_SECONDS {
        return RuntimeCondition::because(
            RuntimePhase::Degraded,
            format!("the control plane has not advanced this runtime for {silent} seconds"),
        );
    }
    const LOOP_ERROR: &str = "the runtime loop reported a problem; see the last error";
    let since = facts.restarted_at.unwrap_or(facts.created_at);
    if facts.last_launch_at.is_none_or(|launched| launched < since) {
        // Nothing was created since the start or restart. With an error on record that
        // is not a start in progress: the loop tried and could not.
        if facts.has_last_error {
            return RuntimeCondition::because(RuntimePhase::Degraded, LOOP_ERROR);
        }
        return RuntimeCondition::because(
            RuntimePhase::Starting,
            if facts.restarted_at.is_some() {
                "restarted; its next execution has not been created yet"
            } else {
                "its first execution has not been created yet"
            },
        );
    }
    let failures = facts.consecutive_failures.max(0);
    let failed_runs = if failures <= 1 {
        "execution".to_string()
    } else {
        format!("{failures} executions in a row")
    };
    match facts.last_run {
        Some(LastRun::Failed) => {
            return RuntimeCondition::because(
                RuntimePhase::Degraded,
                if facts.last_failure_counted && failures > 0 {
                    format!("the last {failed_runs} failed; retrying with backoff")
                } else {
                    "the last execution failed".to_string()
                },
            );
        }
        // Recovered, whatever the count still says.
        Some(LastRun::Succeeded) => {}
        Some(LastRun::Other) if failures > 0 => {
            return RuntimeCondition::because(
                RuntimePhase::Degraded,
                format!(
                    "retrying after {}",
                    if failures == 1 {
                        "a failed execution".to_string()
                    } else {
                        format!("{failures} failed executions in a row")
                    }
                ),
            );
        }
        None if failures > 0 => {
            return RuntimeCondition::because(
                RuntimePhase::Degraded,
                format!("the last {failed_runs} failed; retrying with backoff"),
            );
        }
        Some(LastRun::Other) | None => {}
    }
    if facts.has_last_error {
        return RuntimeCondition::because(RuntimePhase::Degraded, LOOP_ERROR);
    }
    match facts.instance_state {
        Some(state @ ("degraded" | "failed")) => RuntimeCondition::because(
            RuntimePhase::Degraded,
            format!("its harness instance is {state}"),
        ),
        Some("starting") => {
            RuntimeCondition::because(RuntimePhase::Starting, "its harness instance is starting")
        }
        _ => RuntimeCondition::plain(RuntimePhase::Running),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    /// A healthy runtime: ticking, an execution created a minute ago and still going.
    fn facts(now: DateTime<Utc>) -> RuntimeFacts<'static> {
        RuntimeFacts {
            status: "running",
            now,
            created_at: now - Duration::hours(1),
            restarted_at: None,
            last_launch_at: Some(now - Duration::minutes(1)),
            last_heartbeat_at: now - Duration::seconds(3),
            consecutive_failures: 0,
            last_run: Some(LastRun::Other),
            last_failure_counted: false,
            has_last_error: false,
            instance_state: None,
        }
    }

    #[test]
    fn a_runtime_without_an_instance_that_runs_is_running() {
        let now = Utc::now();
        let condition = runtime_condition(&facts(now));
        assert_eq!(condition, RuntimeCondition::plain(RuntimePhase::Running));
        // An idle or busy instance changes nothing, nor does how a good run stands.
        for state in ["idle", "busy"] {
            for last_run in [Some(LastRun::Succeeded), Some(LastRun::Other), None] {
                let condition = runtime_condition(&RuntimeFacts {
                    instance_state: Some(state),
                    last_run,
                    ..facts(now)
                });
                assert_eq!(condition.phase, RuntimePhase::Running, "{state}");
            }
        }
    }

    #[test]
    fn the_stored_lifecycle_wins_once_the_runtime_is_not_running() {
        let now = Utc::now();
        for (status, phase) in [
            ("stopping", RuntimePhase::Stopping),
            ("stopped", RuntimePhase::Stopped),
            ("failed", RuntimePhase::Stopped),
        ] {
            // Not even failures or silence make a stopping runtime look degraded.
            let condition = runtime_condition(&RuntimeFacts {
                status,
                consecutive_failures: 3,
                last_run: Some(LastRun::Failed),
                has_last_error: true,
                last_heartbeat_at: now - Duration::hours(2),
                instance_state: Some("degraded"),
                ..facts(now)
            });
            assert_eq!(condition, RuntimeCondition::plain(phase), "{status}");
        }
    }

    #[test]
    fn starting_until_the_first_execution_since_start_or_restart_exists() {
        let now = Utc::now();
        let fresh = runtime_condition(&RuntimeFacts {
            created_at: now - Duration::seconds(2),
            last_launch_at: None,
            last_run: None,
            ..facts(now)
        });
        assert_eq!(fresh.phase, RuntimePhase::Starting);
        assert!(fresh.reason.unwrap().contains("first execution"));

        // Restarted after its latest execution was created: starting again, also when
        // that execution failed. The restart answered the failure.
        let restarted = runtime_condition(&RuntimeFacts {
            restarted_at: Some(now - Duration::seconds(2)),
            last_run: Some(LastRun::Failed),
            last_failure_counted: true,
            ..facts(now)
        });
        assert_eq!(restarted.phase, RuntimePhase::Starting);
        assert!(restarted.reason.unwrap().contains("restarted"));

        // An execution created after the restart ends it.
        let launched = runtime_condition(&RuntimeFacts {
            restarted_at: Some(now - Duration::minutes(5)),
            ..facts(now)
        });
        assert_eq!(launched.phase, RuntimePhase::Running);

        // A leased instance that has not reported yet is starting too.
        let instance = runtime_condition(&RuntimeFacts {
            instance_state: Some("starting"),
            ..facts(now)
        });
        assert_eq!(instance.phase, RuntimePhase::Starting);

        // The loop tried to create the first execution and could not: not a start in
        // progress.
        let blocked = runtime_condition(&RuntimeFacts {
            last_launch_at: None,
            last_run: None,
            has_last_error: true,
            ..facts(now)
        });
        assert_eq!(blocked.phase, RuntimePhase::Degraded);
        assert!(blocked.reason.unwrap().contains("see the last error"));
    }

    /// The failure count lags by up to an interval; the latest execution does not.
    #[test]
    fn the_latest_execution_is_believed_before_the_failure_count() {
        let now = Utc::now();
        // Just failed; the loop counts it only when the next execution is due.
        let uncounted = runtime_condition(&RuntimeFacts {
            last_run: Some(LastRun::Failed),
            ..facts(now)
        });
        assert_eq!(uncounted.phase, RuntimePhase::Degraded);
        assert_eq!(
            uncounted.reason.as_deref(),
            Some("the last execution failed")
        );

        // Counted: backing off.
        let counted = |failures| {
            runtime_condition(&RuntimeFacts {
                last_run: Some(LastRun::Failed),
                last_failure_counted: true,
                consecutive_failures: failures,
                has_last_error: true,
                // The instance is being replaced after the failures: still degraded.
                instance_state: Some("starting"),
                ..facts(now)
            })
        };
        assert_eq!(
            counted(1).reason.as_deref(),
            Some("the last execution failed; retrying with backoff")
        );
        assert_eq!(counted(3).phase, RuntimePhase::Degraded);
        assert_eq!(
            counted(3).reason.as_deref(),
            Some("the last 3 executions in a row failed; retrying with backoff")
        );

        // The retry is running: no success yet.
        let retrying = |failures| {
            runtime_condition(&RuntimeFacts {
                last_run: Some(LastRun::Other),
                consecutive_failures: failures,
                ..facts(now)
            })
        };
        assert_eq!(retrying(1).phase, RuntimePhase::Degraded);
        assert_eq!(
            retrying(1).reason.as_deref(),
            Some("retrying after a failed execution")
        );
        assert_eq!(
            retrying(2).reason.as_deref(),
            Some("retrying after 2 failed executions in a row")
        );

        // The retry succeeded. The count is cleared only with the next execution, an
        // interval later; the runtime is running now.
        let recovered = runtime_condition(&RuntimeFacts {
            last_run: Some(LastRun::Succeeded),
            consecutive_failures: 2,
            ..facts(now)
        });
        assert_eq!(recovered, RuntimeCondition::plain(RuntimePhase::Running));

        // Without the execution, the count is all there is.
        let unknown = runtime_condition(&RuntimeFacts {
            last_run: None,
            consecutive_failures: 2,
            ..facts(now)
        });
        assert_eq!(unknown.phase, RuntimePhase::Degraded);
        assert!(unknown.reason.unwrap().contains("2 executions in a row"));
    }

    #[test]
    fn degraded_when_the_instance_reports_trouble_the_loop_errs_or_nothing_ticks() {
        let now = Utc::now();
        for state in ["degraded", "failed"] {
            let condition = runtime_condition(&RuntimeFacts {
                instance_state: Some(state),
                ..facts(now)
            });
            assert_eq!(condition.phase, RuntimePhase::Degraded, "{state}");
            assert!(condition.reason.unwrap().contains(state));
        }

        // The loop could not create the next execution after a good one (a delay, a
        // licence limit, a storage error).
        let delayed = runtime_condition(&RuntimeFacts {
            last_run: Some(LastRun::Succeeded),
            has_last_error: true,
            ..facts(now)
        });
        assert_eq!(delayed.phase, RuntimePhase::Degraded);
        assert!(delayed.reason.unwrap().contains("see the last error"));

        // Nobody advances it: degraded even though it was only just started.
        let silent = runtime_condition(&RuntimeFacts {
            last_heartbeat_at: now - Duration::seconds(RUNTIME_STALE_AFTER_SECONDS),
            last_launch_at: None,
            ..facts(now)
        });
        assert_eq!(silent.phase, RuntimePhase::Degraded);
        assert!(silent.reason.unwrap().contains("has not advanced"));
        let ticking = runtime_condition(&RuntimeFacts {
            last_heartbeat_at: now - Duration::seconds(RUNTIME_STALE_AFTER_SECONDS - 1),
            ..facts(now)
        });
        assert_eq!(ticking.phase, RuntimePhase::Running);
    }

    #[test]
    fn executions_are_read_by_what_the_loop_counts() {
        for status in ["failed", "timed_out"] {
            assert_eq!(LastRun::from_status(status), LastRun::Failed, "{status}");
        }
        assert_eq!(LastRun::from_status("succeeded"), LastRun::Succeeded);
        for status in [
            "queued",
            "dispatched",
            "running",
            "awaiting_approval",
            "cancelled",
            "rejected",
        ] {
            assert_eq!(LastRun::from_status(status), LastRun::Other, "{status}");
        }
    }

    #[test]
    fn phases_are_snake_case_on_the_wire() {
        for phase in [
            RuntimePhase::Starting,
            RuntimePhase::Running,
            RuntimePhase::Degraded,
            RuntimePhase::Stopping,
            RuntimePhase::Stopped,
        ] {
            assert_eq!(serde_json::to_value(phase).unwrap(), phase.as_str());
        }
    }
}
