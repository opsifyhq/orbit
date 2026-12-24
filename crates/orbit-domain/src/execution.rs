use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ValidationReport;

/// Execution lifecycle. Terminal states are final and immutable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    Queued,
    Dispatched,
    Running,
    AwaitingApproval,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Rejected,
}

impl ExecutionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Dispatched => "dispatched",
            Self::Running => "running",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Rejected => "rejected",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::TimedOut | Self::Cancelled | Self::Rejected
        )
    }

    pub fn can_transition_to(&self, next: ExecutionStatus) -> bool {
        use ExecutionStatus::*;
        if self.is_terminal() {
            return false;
        }
        match (*self, next) {
            (a, b) if a == b => true,
            (Queued, Dispatched) => true,
            (Queued, Cancelled) => true,
            (Dispatched, Running) => true,
            (Dispatched, Cancelled) => true,
            (Dispatched, Failed) => true,
            (Dispatched, TimedOut) => true,
            (Running, AwaitingApproval) => true,
            (Running, Succeeded) => true,
            (Running, Failed) => true,
            (Running, TimedOut) => true,
            (Running, Cancelled) => true,
            (Running, Rejected) => true,
            (AwaitingApproval, Running) => true,
            (AwaitingApproval, Rejected) => true,
            (AwaitingApproval, Cancelled) => true,
            (AwaitingApproval, TimedOut) => true,
            (AwaitingApproval, Failed) => true,
            _ => false,
        }
    }

    /// Every status in lifecycle order.
    pub const ALL: [ExecutionStatus; 9] = [
        Self::Queued,
        Self::Dispatched,
        Self::Running,
        Self::AwaitingApproval,
        Self::Succeeded,
        Self::Failed,
        Self::TimedOut,
        Self::Cancelled,
        Self::Rejected,
    ];

    /// Non-terminal statuses from which `next` is a legal transition (excluding `next`
    /// itself). The store uses this to reject e.g. `queued -> succeeded`.
    pub fn sources_for(next: ExecutionStatus) -> Vec<ExecutionStatus> {
        Self::ALL
            .into_iter()
            .filter(|from| *from != next && from.can_transition_to(next))
            .collect()
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "queued" => Self::Queued,
            "dispatched" => Self::Dispatched,
            "running" => Self::Running,
            "awaiting_approval" => Self::AwaitingApproval,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "timed_out" => Self::TimedOut,
            "cancelled" => Self::Cancelled,
            "rejected" => Self::Rejected,
            _ => return None,
        })
    }
}

impl fmt::Display for ExecutionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ExecutionStatus {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown execution status: {value}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TriggerSource {
    Manual,
    Schedule,
    Webhook,
    ConnectorEvent,
    AgentEvent,
    Api,
}

impl TriggerSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Schedule => "schedule",
            Self::Webhook => "webhook",
            Self::ConnectorEvent => "connector_event",
            Self::AgentEvent => "agent_event",
            Self::Api => "api",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "manual" => Self::Manual,
            "schedule" => Self::Schedule,
            "webhook" => Self::Webhook,
            "connector_event" => Self::ConnectorEvent,
            "agent_event" => Self::AgentEvent,
            "api" => Self::Api,
            _ => return None,
        })
    }
}

/// Requested network egress mode.
///
/// Only the deployment default is supported. Restrictive legacy values block starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EgressMode {
    /// Deployment/harness default; no ORBIT-imposed restriction.
    Default,
    /// Only the listed hosts are reachable.
    Allowlist,
    /// No outbound network.
    Denied,
}

/// Desired network egress policy for an agent.
///
/// Restrictive settings remain readable for migration but fail validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NetworkPolicy {
    /// Only default is supported.
    #[serde(default)]
    pub mode: Option<EgressMode>,
    /// Legacy host patterns. Nonempty lists are unsupported.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

/// How many of an agent's runs may wait while no online worker can take them.
pub const MAX_RUNS_WITHOUT_WORKER: i64 = 10;

/// An agent's unfinished runs, as its limit on concurrent runs sees them (ADR 0032).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentLoad {
    /// Runs a worker has, and queued runs that an online worker can take.
    pub active: i64,
    /// Queued runs that no online worker can take. They use nothing, so they do not
    /// count as active.
    pub without_worker: i64,
}

/// Why an agent may not start another run now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRefusal {
    AtLimit { active: i64, maximum: u8 },
    TooManyWithoutWorker { waiting: i64 },
}

impl AgentLoad {
    /// Whether another run may be created under `maxConcurrentExecutions`.
    pub fn may_start(self, maximum: u8) -> Result<(), StartRefusal> {
        if self.active >= i64::from(maximum) {
            return Err(StartRefusal::AtLimit {
                active: self.active,
                maximum,
            });
        }
        if self.without_worker >= MAX_RUNS_WITHOUT_WORKER {
            return Err(StartRefusal::TooManyWithoutWorker {
                waiting: self.without_worker,
            });
        }
        Ok(())
    }
}

/// Limits enforced by the platform and honoured by harness isolation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceLimits {
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    #[serde(default = "default_concurrency")]
    pub max_concurrent_executions: u8,
    #[serde(default = "default_memory")]
    pub memory_mb: u32,
    #[serde(default = "default_cpu")]
    pub cpu_millis: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Legacy read-only field. Remove it before saving or running an agent. No harness enforces a run-wide token cap.
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkPolicy>,
}

fn default_timeout() -> u64 {
    300
}
fn default_concurrency() -> u8 {
    1
}
fn default_memory() -> u32 {
    1024
}
fn default_cpu() -> u32 {
    500
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            timeout_seconds: default_timeout(),
            max_concurrent_executions: default_concurrency(),
            memory_mb: default_memory(),
            cpu_millis: default_cpu(),
            max_output_tokens: None,
            network: None,
        }
    }
}

impl ResourceLimits {
    pub fn unsupported_network(&self) -> Option<crate::ValidationIssue> {
        let network = self.network.as_ref()?;
        let path = match network.mode {
            Some(EgressMode::Allowlist | EgressMode::Denied) => "spec.resources.network.mode",
            _ if !network.allowed_hosts.is_empty() => "spec.resources.network.allowedHosts",
            _ => return None,
        };
        Some(crate::ValidationIssue::new(path,
          "Per-agent egress restrictions are unsupported. Enforce isolation on the worker network before removing the restriction."))
    }

    // Keep decoding old versions for inspection and export. A model response limit
    // cannot enforce a budget across all calls in an execution.
    pub fn unsupported_output_cap(&self) -> Option<crate::ValidationIssue> {
        self.max_output_tokens.map(|_| crate::ValidationIssue::new(
            "spec.resources.maxOutputTokens",
            "No harness enforces a per-run output token budget. Remove maxOutputTokens to run without this cap.",
        ))
    }

    pub fn validate(&self) -> ValidationReport {
        let mut report = ValidationReport::default();
        if !(1..=86_400).contains(&self.timeout_seconds) {
            report.push("spec.resources.timeoutSeconds", "must be 1..=86400");
        }
        if !(1..=20).contains(&self.max_concurrent_executions) {
            report.push("spec.resources.maxConcurrentExecutions", "must be 1..=20");
        }
        if !(64..=65_536).contains(&self.memory_mb) {
            report.push("spec.resources.memoryMb", "must be 64..=65536");
        }
        if !(100..=64_000).contains(&self.cpu_millis) {
            report.push("spec.resources.cpuMillis", "must be 100..=64000");
        }
        if let Some(issue) = self.unsupported_output_cap() {
            report.issues.push(issue);
        }
        if let Some(issue) = self.unsupported_network() {
            report.issues.push(issue);
        }
        if let Some(network) = &self.network {
            if network.mode == Some(EgressMode::Allowlist) && network.allowed_hosts.is_empty() {
                report.push(
                    "spec.resources.network.allowedHosts",
                    "allowlist mode requires at least one host",
                );
            }
            for host in &network.allowed_hosts {
                if let Some(message) = invalid_host_reason(host) {
                    report.push("spec.resources.network.allowedHosts", message);
                }
            }
        }
        report
    }
}

/// Why an egress host pattern is invalid, or `None` when acceptable.
/// Accepts `example.com`, `api.example.com` or `*.example.com`; never a bare `*`.
fn invalid_host_reason(host: &str) -> Option<String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Some("host must not be empty or whitespace".into());
    }
    if trimmed != host {
        return Some(format!(
            "host must not have surrounding whitespace: '{host}'"
        ));
    }
    if host == "*" {
        return Some("'*' is not allowed; list explicit hosts or a '*.domain' pattern".into());
    }
    if host.len() > 253 {
        return Some(format!("host is too long: {host}"));
    }
    let body = host.strip_prefix("*.").unwrap_or(host);
    let labels_ok = body.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    if !labels_ok {
        return Some(format!("invalid host pattern: {host}"));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionEventKind {
    Status,
    Log,
    ToolCall,
    Output,
    Error,
    Metric,
}

impl ExecutionEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Log => "log",
            Self::ToolCall => "tool_call",
            Self::Output => "output",
            Self::Error => "error",
            Self::Metric => "metric",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "status" => Self::Status,
            "log" => Self::Log,
            "tool_call" => Self::ToolCall,
            "output" => Self::Output,
            "error" => Self::Error,
            "metric" => Self::Metric,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_millis: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_time_ms: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_states_are_final() {
        for status in [
            ExecutionStatus::Succeeded,
            ExecutionStatus::Failed,
            ExecutionStatus::TimedOut,
            ExecutionStatus::Cancelled,
            ExecutionStatus::Rejected,
        ] {
            assert!(status.is_terminal());
            assert!(!status.can_transition_to(ExecutionStatus::Running));
        }
    }

    #[test]
    fn happy_path_transitions() {
        use ExecutionStatus::*;
        assert!(Queued.can_transition_to(Dispatched));
        assert!(Dispatched.can_transition_to(Running));
        assert!(Running.can_transition_to(Succeeded));
        assert!(Running.can_transition_to(AwaitingApproval));
        assert!(AwaitingApproval.can_transition_to(Running));
        assert!(!Queued.can_transition_to(Running));
        assert!(!Succeeded.can_transition_to(Failed));
        assert!(!Queued.can_transition_to(Succeeded));
        assert!(!Dispatched.can_transition_to(Succeeded));
    }

    #[test]
    fn terminal_sources_follow_the_table() {
        use ExecutionStatus::*;
        assert_eq!(ExecutionStatus::sources_for(Succeeded), vec![Running]);
        assert_eq!(
            ExecutionStatus::sources_for(Cancelled),
            vec![Queued, Dispatched, Running, AwaitingApproval]
        );
        assert!(!ExecutionStatus::sources_for(Failed).contains(&Queued));
        for terminal in [Succeeded, Failed, TimedOut, Cancelled, Rejected] {
            assert!(!ExecutionStatus::sources_for(Failed).contains(&terminal));
        }
    }

    #[test]
    fn legacy_token_cap_remains_readable_but_fails_validation() {
        let limits: ResourceLimits = serde_json::from_str(r#"{"maxOutputTokens":42}"#).unwrap();
        assert_eq!(
            serde_json::to_value(&limits).unwrap()["maxOutputTokens"],
            42
        );
        assert_eq!(
            limits.validate().issues[0].path,
            "spec.resources.maxOutputTokens"
        );
        assert!(ResourceLimits::default().validate().is_valid());
    }

    #[test]
    fn resource_bounds() {
        let mut limits = ResourceLimits::default();
        assert!(limits.validate().is_valid());
        limits.timeout_seconds = 0;
        assert!(!limits.validate().is_valid());
        limits = ResourceLimits::default();
        limits.network = Some(NetworkPolicy {
            mode: Some(EgressMode::Allowlist),
            allowed_hosts: vec![],
        });
        assert!(!limits.validate().is_valid());
    }

    fn network_report(mode: Option<EgressMode>, hosts: &[&str]) -> ValidationReport {
        let limits = ResourceLimits {
            network: Some(NetworkPolicy {
                mode,
                allowed_hosts: hosts.iter().map(|h| h.to_string()).collect(),
            }),
            ..ResourceLimits::default()
        };
        limits.validate()
    }

    #[test]
    fn egress_hosts_reject_wildcard_empty_and_invalid() {
        for bad in [
            "*",
            "",
            "   ",
            " example.com",
            "exa mple.com",
            "-a.com",
            "a..com",
            "*.",
            "a.*.com",
            "**.com",
            "http://x.com",
        ] {
            let report = network_report(Some(EgressMode::Allowlist), &[bad]);
            assert!(
                report
                    .issues
                    .iter()
                    .any(|issue| issue.path.ends_with("allowedHosts")),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn valid_host_patterns_still_require_unsupported_egress() {
        let report = network_report(
            Some(EgressMode::Allowlist),
            &[
                "example.com",
                "api.example.com",
                "*.example.com",
                "localhost",
            ],
        );
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].path, "spec.resources.network.mode");
        assert!(network_report(Some(EgressMode::Default), &[]).is_valid());
        assert!(network_report(None, &[]).is_valid());
        assert!(!network_report(None, &["example.org"]).is_valid());
        assert!(!network_report(Some(EgressMode::Denied), &[]).is_valid());
    }
}

#[cfg(test)]
mod agent_load_tests {
    use super::*;

    #[test]
    fn a_run_without_a_worker_does_not_use_the_limit() {
        let load = |active, without_worker| AgentLoad {
            active,
            without_worker,
        };
        assert_eq!(load(0, 0).may_start(1), Ok(()));
        assert_eq!(load(0, 3).may_start(1), Ok(()));
        assert_eq!(
            load(1, 0).may_start(1),
            Err(StartRefusal::AtLimit {
                active: 1,
                maximum: 1
            })
        );
        assert_eq!(load(1, 5).may_start(2), Ok(()));
        // They may not pile up without end.
        assert_eq!(
            load(0, MAX_RUNS_WITHOUT_WORKER).may_start(20),
            Err(StartRefusal::TooManyWithoutWorker {
                waiting: MAX_RUNS_WITHOUT_WORKER
            })
        );
    }
}
