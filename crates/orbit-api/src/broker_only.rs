//! Broker-only access for work under a completion policy (#703, ADR 0020).
//!
//! An attempt that is held to a completion policy is only handed to a worker that
//! declared what the policy asks of it, and its harness is given no credential for
//! the code host: a credentialed write can then only pass the broker, where it is
//! policed and recorded. This module holds the decisions; the worker API applies
//! them at claim, at context and at start.
//!
//! It is not a sandbox. It removes the credentials ORBIT hands out and refuses a
//! worker that found one lying around. It does not police the network, and it does
//! not stop a process that reads another process's memory.
use crate::error::ApiError;
use orbit_contracts::binding::DeliveryBinding;
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_domain::guarantees::{
    is_ambient_credential_name, worker_requirement, ContractVersion, ExecutionProfile, GoalKind,
    Guarantee, WorkerGuarantees,
};
use orbit_domain::work::CodeHostKind;
use uuid::Uuid;

/// The key in a team run's input that holds what its policy asks of a worker.
pub const WORKER_REQUIREMENT: &str = "workerRequirement";

/// What a run's frozen policy says about how it may be run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunPolicy {
    pub host: CodeHostKind,
    pub version: ContractVersion,
    pub goal: GoalKind,
    /// The connection whose credential the broker uses for this run.
    pub connection_id: Uuid,
}

impl RunPolicy {
    /// From a team run's input: a version 2 binding, or a version 1 GitHub snapshot.
    /// `None` for a run without a policy. An invalid one is an error, never "none".
    pub fn of_run_input(run: Uuid, input: &serde_json::Value) -> Result<Option<Self>, String> {
        if let Some(binding) =
            DeliveryBinding::from_run_input(run, input).map_err(|e| e.to_string())?
        {
            return Ok(Some(Self {
                host: binding.work.repository.instance.kind,
                version: ContractVersion::V2,
                goal: binding.goal.kind(),
                connection_id: binding.connection_id,
            }));
        }
        Ok(GithubCompletionSnapshot::from_run_input(input)
            .map_err(|e| e.to_string())?
            .map(|snapshot| Self {
                host: CodeHostKind::Github,
                version: ContractVersion::V1,
                goal: GoalKind::of_v1(&snapshot.policy),
                connection_id: snapshot.connection_id,
            }))
    }

    pub fn requirement(&self) -> Vec<String> {
        worker_requirement(self.host, self.version, self.goal)
    }

    pub fn profile(&self) -> ExecutionProfile {
        ExecutionProfile::of(self.goal)
    }

    pub fn broker_only(&self) -> orbit_contracts::BrokerOnly {
        orbit_contracts::BrokerOnly {
            code_host: self.host,
            profile: self.profile(),
        }
    }
}

pub fn host_name(host: CodeHostKind) -> &'static str {
    match host {
        CodeHostKind::Github => "GitHub",
        CodeHostKind::Gitlab => "GitLab",
    }
}

/// What the control plane credits of a worker's declaration. The worker says what it
/// found on its own machine; the control plane knows what it would itself hand the
/// harness. Where it would hand out a token for a code host, the worker's
/// `broker_only_writes` for that host does not hold, whatever the worker declared.
pub fn credited(
    declared: Option<&WorkerGuarantees>,
    hands_out: impl Fn(CodeHostKind) -> bool,
) -> Option<WorkerGuarantees> {
    let mut credited = declared?.clone();
    for host in CodeHostKind::ALL {
        if hands_out(host) {
            credited = credited.without(host, Guarantee::BrokerOnlyWrites);
        }
    }
    Some(credited)
}

/// The entries of `required` that the credited declaration does not cover.
pub fn missing(required: &[String], credited: Option<&WorkerGuarantees>) -> Vec<String> {
    let entries = WorkerGuarantees::entries(credited);
    required
        .iter()
        .filter(|entry| !entries.contains(entry))
        .cloned()
        .collect()
}

/// What the workers of one run guaranteed together: a guarantee counts only when
/// every worker that took one of the run's executions was credited with it. `None`
/// when no worker took any.
pub fn of_run(taken: &[Option<serde_json::Value>]) -> Option<WorkerGuarantees> {
    let declared: Vec<Option<WorkerGuarantees>> = taken
        .iter()
        .map(|value| value.clone().and_then(|v| serde_json::from_value(v).ok()))
        .collect();
    if declared.is_empty() {
        return None;
    }
    let code_hosts = CodeHostKind::ALL
        .into_iter()
        .map(|host| {
            let mut sets = declared
                .iter()
                .map(|d| WorkerGuarantees::for_provider(d.as_ref(), host));
            let first = sets.next().unwrap_or_default();
            let common = sets.fold(first, |common, next| {
                orbit_domain::guarantees::GuaranteeSet::of(common.iter().filter(|g| next.has(*g)))
            });
            (host.as_str().to_owned(), common)
        })
        .collect();
    Some(WorkerGuarantees {
        version: orbit_domain::guarantees::WORKER_GUARANTEES_VERSION,
        code_hosts,
        // Asked of a worker before it takes a run; a delivery result does not read it.
        serves: Vec::new(),
    })
}

/// "broker_only_writes and check_receipts" from `github:broker_only_writes`, ….
pub fn guarantee_names(entries: &[String]) -> String {
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| {
            entry
                .split_once(':')
                .map_or(entry.as_str(), |(_, name)| name)
        })
        .collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.join(""),
    }
}

/// The refusal for a worker that was started for one execution and does not cover
/// what the execution's policy asks. Nothing has run and nothing was handed out.
pub fn launch_refusal(missing: &[String]) -> String {
    use orbit_domain::guarantees::WORKER_STORES_EVIDENCE;
    let (evidence, guarantees): (Vec<String>, Vec<String>) = missing
        .iter()
        .cloned()
        .partition(|entry| entry == WORKER_STORES_EVIDENCE);
    let no_store = "cannot store the artifact its work contract requires";
    if guarantees.is_empty() && !evidence.is_empty() {
        return format!(
            "The worker started for this run {no_store}. Nothing was run. Use a worker \
             image of this ORBIT version."
        );
    }
    let also = if evidence.is_empty() {
        String::new()
    } else {
        format!(" It also {no_store}.")
    };
    format!(
        "The worker started for this run does not guarantee {}.{also} Nothing was run. \
         Use a worker image of this ORBIT version whose home directory holds no \
         code-host login, and a worker profile that does not hand the GitHub or \
         GitLab CLI a token; Workers shows what each worker declared.",
        guarantee_names(&guarantees)
    )
}

/// Refuse a variable that would give the harness a credential for the run's code
/// host by its name alone. `origin` says where the variable comes from.
pub fn refuse_names<'a>(
    policy: &RunPolicy,
    names: impl IntoIterator<Item = &'a str>,
    origin: &str,
) -> Result<(), ApiError> {
    match names
        .into_iter()
        .find(|name| is_ambient_credential_name(policy.host, name))
    {
        Some(name) => Err(ApiError::conflict(format!(
            "This work is held to a completion policy, so its harness gets no {host} \
             credential and every write goes through the broker. {origin} sets {name}. \
             Remove that variable, or remove the completion policy from the work source.",
            host = host_name(policy.host),
        ))),
        None => Ok(()),
    }
}

/// Refuse a variable, whatever its name, whose value is the credential of a
/// connection of the run's code host: the run's own or any other of the organization.
pub fn refuse_values<'a>(
    policy: &RunPolicy,
    values: impl IntoIterator<Item = (&'a str, &'a str)>,
    credentials: &[String],
    origin: &str,
) -> Result<(), ApiError> {
    match values.into_iter().find(|(_, value)| {
        !value.is_empty() && credentials.iter().any(|credential| credential == value)
    }) {
        Some((name, _)) => Err(connection_variable(policy, name, origin)),
        None => Ok(()),
    }
}

/// The refusal for a variable that carries the credential of a connection of the
/// run's code host.
pub fn connection_variable(policy: &RunPolicy, name: &str, origin: &str) -> ApiError {
    ApiError::conflict(format!(
        "This work is held to a completion policy, so its harness gets no {host} \
         credential and every write goes through the broker. {origin} sets {name} to \
         the credential of a {host} connection. Remove that variable, or remove the \
         completion policy from the work source.",
        host = host_name(policy.host),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What stops an API replica from before work contracts at the context of a run
    /// it launched a worker for (#739): it knows no such entry, so no declaration
    /// covers it. This function is unchanged since those releases.
    #[test]
    fn what_the_control_plane_owes_is_missing_from_every_worker_declaration() {
        let everything = WorkerGuarantees::of_this_build(CodeHostKind::ALL);
        let required = [orbit_domain::guarantees::CONTROL_PLANE_NARROWS.to_owned()];
        assert_eq!(missing(&required, Some(&everything)), required);
        assert_eq!(missing(&required, None), required);
        // The same for what a team's step asks, which the replica that first
        // narrowed runs does not set aside as the control plane's own.
        let team = [orbit_domain::guarantees::CONTROL_PLANE_NARROWS_TEAM.to_owned()];
        assert_eq!(missing(&team, Some(&everything)), team);
        assert!(orbit_domain::guarantees::owed_by_control_plane(&team[0]));
        assert!(orbit_domain::guarantees::owed_by_control_plane(
            &required[0]
        ));
        assert!(!orbit_domain::guarantees::owed_by_control_plane(
            "github:broker_only_writes"
        ));
    }
    /// #740: what a worker does not serve is not named as a code-host guarantee.
    #[test]
    fn the_refusal_says_which_of_the_two_a_worker_lacks() {
        let evidence = orbit_domain::guarantees::WORKER_STORES_EVIDENCE.to_owned();
        let only = launch_refusal(std::slice::from_ref(&evidence));
        assert!(only.contains("cannot store the artifact"), "{only}");
        assert!(!only.contains("does not guarantee"), "{only}");
        let both = launch_refusal(&["github:broker_only_writes".to_owned(), evidence]);
        assert!(
            both.contains("does not guarantee broker_only_writes. It also cannot store"),
            "{both}"
        );
        assert!(!both.contains("stores-evidence"), "{both}");
    }
    use CodeHostKind::*;

    fn policy(host: CodeHostKind, goal: GoalKind) -> RunPolicy {
        RunPolicy {
            host,
            version: ContractVersion::V2,
            goal,
            connection_id: Uuid::nil(),
        }
    }

    #[test]
    fn a_token_the_control_plane_hands_out_is_not_credited_as_broker_only() {
        let declared = WorkerGuarantees::of_this_build(CodeHostKind::ALL);
        let change = policy(Github, GoalKind::TestedChange).requirement();
        let read = policy(Gitlab, GoalKind::ReadOnly).requirement();

        let clean = credited(Some(&declared), |_| false);
        assert!(missing(&change, clean.as_ref()).is_empty());
        assert!(missing(&read, clean.as_ref()).is_empty());

        // A profile that gives `gh` a token: GitHub policy work waits for another
        // worker, GitLab work is untouched.
        let with_gh = credited(Some(&declared), |host| host == Github);
        assert_eq!(
            missing(&change, with_gh.as_ref()),
            vec!["github:broker_only_writes"]
        );
        assert!(missing(&read, with_gh.as_ref()).is_empty());

        // No declaration credits nothing, and work without a policy needs nothing.
        assert_eq!(credited(None, |_| false), None);
        assert_eq!(missing(&change, None), change);
        assert!(missing(&[], None).is_empty());
        assert_eq!(
            guarantee_names(&change),
            "check_receipts, exact_review, write_receipts and broker_only_writes"
        );
        assert_eq!(guarantee_names(&read), "broker_only_writes");
    }

    #[test]
    fn a_policy_run_is_refused_a_code_host_credential_by_name_or_by_value() {
        let github = policy(Github, GoalKind::TestedChange);
        let refused = refuse_names(&github, ["PATH", "gh_token"], "The team").unwrap_err();
        assert_eq!(refused.status, axum::http::StatusCode::CONFLICT);
        assert!(
            refused.message.contains("The team sets gh_token"),
            "{}",
            refused.message
        );
        assert!(refused.message.contains("GitHub"));
        // Another host's variable is not this run's business.
        assert!(refuse_names(&github, ["GITLAB_TOKEN", "NPM_TOKEN"], "The team").is_ok());

        let gitlab = policy(Gitlab, GoalKind::ReadOnly);
        let refused = refuse_values(
            &gitlab,
            [("NPM_TOKEN", "other"), ("DEPLOY_KEY", "s3cr3t")],
            // The run's own connection and a second one of the same code host.
            &["first".to_string(), "s3cr3t".to_string()],
            "The worker profile",
        )
        .unwrap_err();
        assert!(refused.message.contains("DEPLOY_KEY"));
        // The message names the variable and never the value.
        assert!(!refused.message.contains("s3cr3t"));
        assert!(refuse_values(&gitlab, [("A", "")], &[String::new()], "The team").is_ok());
        assert!(refuse_values(&gitlab, [("A", "x")], &["y".to_string()], "The team").is_ok());
        assert!(refuse_values(&gitlab, [("A", "x")], &[], "The team").is_ok());
    }

    #[test]
    fn a_run_guarantees_only_what_every_worker_that_took_part_was_credited_with() {
        let all = serde_json::json!(WorkerGuarantees::of_this_build(CodeHostKind::ALL));
        let older = serde_json::json!({"version": 2, "codeHosts": {
            "gitlab": ["check_receipts", "exact_review", "write_receipts"]}});
        // #703: a worker of the declaration version before took part. Nothing it
        // declared counts, so the run guarantees nothing.
        let before = serde_json::json!({"version": 1, "codeHosts": {"gitlab": [
            "check_receipts", "exact_review", "write_receipts", "broker_only_writes"]}});
        let change = policy(Gitlab, GoalKind::TestedChange).requirement();
        assert_eq!(of_run(&[]), None);
        assert_eq!(
            missing(&change, of_run(&[Some(all.clone()), Some(before)]).as_ref()).len(),
            4
        );
        assert!(missing(
            &change,
            of_run(&[Some(all.clone()), Some(all.clone())]).as_ref()
        )
        .is_empty());
        assert_eq!(
            missing(&change, of_run(&[Some(all.clone()), Some(older)]).as_ref()),
            vec!["gitlab:broker_only_writes"]
        );
        // One worker that declared nothing leaves nothing.
        assert_eq!(
            missing(&change, of_run(&[Some(all), None]).as_ref()),
            change
        );
    }

    #[test]
    fn a_run_without_a_policy_has_none() {
        assert_eq!(
            RunPolicy::of_run_input(Uuid::nil(), &serde_json::json!({"task": "x"})),
            Ok(None)
        );
    }
}
