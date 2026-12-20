//! ORBIT domain model.
//!
//! This crate is pure: no I/O, no database, no HTTP. It owns the vocabulary shared by
//! the control plane, harness adapters and the generated API contract.

pub mod agent;
pub mod auth_secret;
pub mod autonomy;
pub mod completion;
pub mod delivery;
pub mod docker_sandbox;
pub mod error;
pub mod execution;
pub mod guarantees;
pub mod harness_kind;
pub mod ids;
pub mod measures;
pub mod names;
pub mod outbound_env;
pub mod pagination;
pub mod recovery;
pub mod required_tools;
pub mod runtime;
pub mod schedule;
pub mod step_data;
pub mod tool_policy;
pub mod work;
pub mod worker_resources;
pub mod workflow;
pub mod yaml;

pub use agent::*;
pub use auth_secret::{is_dns_label, AuthSecretPolicy, AUTH_SECRETS_ENV, DEFAULT_AUTH_SECRETS};
pub use autonomy::*;
pub use docker_sandbox::{DockerSandbox, HostGateway};
pub use error::*;
pub use execution::*;
pub use harness_kind::*;
pub use ids::*;
pub use names::{name_length_issue, MAX_NAME_CHARS};
pub use outbound_env::{is_outbound_policy_env, outbound_policy_env, OUTBOUND_POLICY_ENV};
pub use pagination::*;
pub use required_tools::{required_tools_issues, MAX_REQUIRED_TOOLS, WORKER_TOOL_SLUGS};
pub use runtime::{
    runtime_condition, LastRun, RuntimeCondition, RuntimeFacts, RuntimePhase,
    RUNTIME_STALE_AFTER_SECONDS,
};
pub use schedule::{
    next_occurrence, parse_timezone, schedule_issues, stored_schedule_issues, validate_schedule,
    ScheduleError,
};
pub use tool_policy::*;
pub use worker_resources::*;
pub use workflow::*;

/// Definition API version accepted by this build.
pub const AGENT_API_VERSION: &str = "orbit.io/v1";
pub const AGENT_KIND: &str = "Agent";

/// SHA-256 of `bytes`, in lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Canonical JSON hash used for agent version checksums: [`sha256_hex`] of the compact
/// JSON. The types hashed here (string-keyed maps and structs) always serialize; a value
/// that could not would hash like empty input.
pub fn canonical_checksum<T: serde::Serialize>(value: &T) -> String {
    sha256_hex(&serde_json::to_vec(value).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_checksum_is_the_sha256_of_compact_json() {
        // These digests are stored (agent versions, approvals): they must not change.
        assert_eq!(
            canonical_checksum(&serde_json::json!({ "a": 1 })),
            "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
