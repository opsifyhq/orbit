//! Provider readiness of an agent team's work source, before anything starts (#703).
//!
//! One read-only answer for GitHub and GitLab: the instance the connection points
//! at, what the credential may do there, what the broker would allow, which checks
//! need which runtime, and which live worker may take the work. Nothing is written
//! to the code host to find out, no credential leaves, and nothing is assumed: a
//! fact that could not be read is reported as not read.
use super::github_preview::{code_host_decisions, team_step_spec};
use crate::{access::AccessScope, error::ApiError, state::AppState, team_runs};
use axum::{
    extract::{Path, State},
    Extension, Json,
};
use orbit_domain::guarantees::{
    adapter_guarantees, negotiate, required, worker_requirement, ContractVersion, ExecutionProfile,
    GoalKind, Party, WorkerGuarantees,
};
use orbit_domain::work::CodeHostKind;
use orbit_domain::PolicyDecision;
use orbit_security::{body::BodyError, AuthContext, Permission};
use orbit_store::{models::WorkerProfile, StoreError};
use serde::Serialize;
use std::collections::HashMap;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProviderReadiness {
    /// `github` or `gitlab`. Absent when the team has no enabled work source on a
    /// code host; then nothing else is filled in.
    pub code_host: Option<String>,
    /// The origin of the instance the connection points at.
    pub host: Option<String>,
    /// False when the connection sets no `baseUrl` and the provider's public
    /// default would be used.
    pub host_configured: bool,
    /// The repository, project or group the source reads.
    pub target: Option<String>,
    /// The connection's allow-list (`allowedRepositories`, `allowedProjects`, and for
    /// GitLab the group and `allowedGroups`). Empty means the connection sets none.
    pub scope: Vec<String>,
    /// `issue_read` or `supervised_change`, from the completion policy. Absent
    /// without one: such runs are not verified and run as before.
    pub profile: Option<String>,
    /// Whether a run started now can end as verified in this ORBIT version.
    pub verifiable: bool,
    /// What is missing for that, with who owes it.
    pub missing_guarantees: Vec<MissingView>,
    pub permission: PermissionView,
    /// What the broker would decide for the first step's agent.
    pub capabilities: Vec<CapabilityView>,
    /// The required checks and the tool each needs on the worker.
    pub checks: Vec<CheckView>,
    pub workers: Vec<WorkerReadiness>,
    /// What stands in the way, each with what to do about it.
    pub problems: Vec<Problem>,
    /// No problem is blocking: the work can start and a live worker may take it.
    /// Says nothing about whether it can end as verified; that is `verifiable`.
    pub ready: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MissingView {
    pub guarantee: String,
    /// `adapter` (this ORBIT version) or `worker`.
    pub owed_by: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PermissionView {
    /// `sufficient`, `insufficient`, `refused`, `unreadable`, `unknown` or `not_checked`.
    pub status: String,
    /// What the code host reports for the credential, in its own words.
    pub access: Option<String>,
    pub detail: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityView {
    pub capability: String,
    pub decision: PolicyDecision,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckView {
    pub id: String,
    /// The tool the check starts, by the slug workers report. Absent for a check
    /// this ORBIT version does not know.
    pub runtime: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerReadiness {
    pub worker_id: String,
    pub version: Option<String>,
    pub live: bool,
    /// The worker's setup. Empty, like `isolation` and `profileHandsOutToken`, when the
    /// caller may not see that setup.
    pub profile: Option<String>,
    /// Live, served by the queue, and nothing below is missing.
    pub eligible: bool,
    /// Why the queue gives the worker none of this work, whatever it declares: another
    /// harness, its setup, or a worker started for one run. Follows the worker's name.
    pub not_served: Option<String>,
    /// Guarantees the work needs that the worker is not credited with.
    pub missing_guarantees: Vec<String>,
    /// Where the worker's declaration stands against the version this API credits:
    /// `none`, `older` (replace the worker), `current` or `newer` (upgrade the API).
    #[schema(value_type = String)]
    pub declaration: orbit_domain::guarantees::DeclarationAge,
    /// Check runtimes the worker did not report.
    pub missing_tools: Vec<String>,
    /// Where the worker found a code-host credential within its harness's reach.
    pub isolation: Vec<orbit_contracts::IsolationFinding>,
    /// The worker's profile hands the harness a token for this code host.
    pub profile_hands_out_token: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub code: String,
    pub message: String,
    /// A blocking problem keeps work under the policy from starting or from being
    /// taken by a worker. Whether it can end as verified is `verifiable`.
    pub blocking: bool,
}

fn problem(code: &str, blocking: bool, message: impl Into<String>) -> Problem {
    Problem {
        code: code.into(),
        message: message.into(),
        blocking,
    }
}

const PUBLIC_HOSTS: [&str; 2] = ["https://github.com", "https://gitlab.com"];

#[utoipa::path(get, path = "/api/v1/agent-teams/{team_id}/readiness", tag = "agent-teams",
    params(("team_id" = Uuid, Path)), responses((status = 200, body = ProviderReadiness)))]
pub async fn get_readiness(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(team_id): Path<Uuid>,
) -> Result<Json<ProviderReadiness>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let team = super::teams::require_team_view(&state, &auth, team_id).await?;
    let def = team_runs::parse_definition(&team)?;
    let mut view = ProviderReadiness {
        code_host: None,
        host: None,
        host_configured: false,
        target: None,
        scope: vec![],
        profile: None,
        verifiable: false,
        missing_guarantees: vec![],
        permission: PermissionView {
            status: "not_checked".into(),
            access: None,
            detail: "Nothing to check.".into(),
        },
        capabilities: vec![],
        checks: vec![],
        workers: vec![],
        problems: vec![],
        ready: false,
    };
    let Some((source, host)) = def.work_source.as_ref().and_then(|source| {
        let host = CodeHostKind::parse(&source.provider)?;
        source.enabled.then_some((source, host))
    }) else {
        view.problems.push(problem(
            "no_work_source",
            true,
            "The team has no enabled GitHub or GitLab work source.",
        ));
        return Ok(Json(view));
    };
    let name = crate::broker_only::host_name(host);
    view.code_host = Some(host.as_str().into());
    // One repository or project is checked for access; a GitLab group is a scope,
    // not one project.
    let single = match host {
        CodeHostKind::Github => source.repository.clone(),
        CodeHostKind::Gitlab => source.project.clone(),
    };
    view.target = single.clone().or_else(|| source.group_id.clone());

    // The policy, and what it asks of this ORBIT version and of a worker.
    let goal = source.completion_policy.as_ref().map(GoalKind::of_v1);
    let version = match host {
        CodeHostKind::Github => ContractVersion::V1,
        CodeHostKind::Gitlab => ContractVersion::V2,
    };
    let requirement = goal.map_or_else(Vec::new, |goal| worker_requirement(host, version, goal));
    match goal {
        Some(goal) => {
            view.profile = Some(ExecutionProfile::of(goal).as_str().into());
            let current = WorkerGuarantees::of_this_build([host]);
            let refusal = negotiate(
                host,
                &required(version, goal),
                &adapter_guarantees(host),
                Some(&current),
            )
            .err();
            view.missing_guarantees = refusal
                .iter()
                .flat_map(|refusal| &refusal.missing)
                .map(|m| MissingView {
                    guarantee: m.guarantee.as_str().into(),
                    owed_by: match m.party {
                        Party::Adapter => "adapter".into(),
                        Party::Worker => "worker".into(),
                    },
                })
                .collect();
            view.verifiable = refusal.is_none();
            if let Some(refusal) = refusal {
                view.problems.push(problem(
                    "adapter_guarantees",
                    false,
                    format!(
                        "This ORBIT version does not yet guarantee {} for {name}. Runs \
                         start, are policed and recorded, and their result stays below \
                         verified.",
                        refusal
                            .missing
                            .iter()
                            .map(|m| m.guarantee.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
        None => view.problems.push(problem(
            "no_policy",
            false,
            "The work source has no completion policy. Runs are not verified, and any \
             worker may take them.",
        )),
    }
    if let orbit_domain::completion::GoalRef::TestedChange {
        required_checks, ..
    } = source
        .completion_policy
        .as_ref()
        .map_or(orbit_domain::completion::GoalRef::ReadOnly, |p| p.goal())
    {
        view.checks = required_checks
            .iter()
            .map(|id| CheckView {
                id: id.clone(),
                runtime: orbit_contracts::checks::runtime(id).map(str::to_owned),
            })
            .collect();
    }
    let runtimes: Vec<String> = view
        .checks
        .iter()
        .filter_map(|check| check.runtime.clone())
        .collect();

    let access = AccessScope::load(&state, &auth).await?;
    // The connection: its host, its scope, and what its credential may do.
    match source.connection_id {
        None => view.problems.push(problem(
            "no_connection",
            true,
            format!("The work source names no {name} connection. Choose one on the team."),
        )),
        Some(connection_id) => {
            match crate::work_sources::work_source_connection(&state, &team, connection_id).await {
                Err(error) => view.problems.push(problem(
                    "connection",
                    true,
                    format!("The {name} connection cannot be used: {error}."),
                )),
                // Seeing a team does not show its connection. A viewer who may not
                // see the connection is told nothing of it, and the code host is
                // not asked on their behalf.
                Ok(connection)
                    if !(auth.can(Permission::ConnectionsRead)
                        && access.can_view(
                            connection.owner_user_id,
                            connection.owner_team_id,
                            &connection.visibility,
                        )) =>
                {
                    view.problems.push(problem(
                        "connection_hidden",
                        false,
                        format!(
                            "You may not see this team's {name} connection, so its instance, \
                             scope and access are not shown here."
                        ),
                    ));
                    view.permission.detail = "Not checked: you may not see the connection.".into();
                }
                Ok(connection) => {
                    let config = &connection.config;
                    let list = |key: &str| -> Vec<String> {
                        config[key]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str())
                            .map(|v| v.trim().to_owned())
                            .filter(|v| !v.is_empty())
                            .collect()
                    };
                    view.scope = match host {
                        CodeHostKind::Github => list("allowedRepositories"),
                        CodeHostKind::Gitlab => {
                            let mut scope = list("allowedProjects");
                            scope.extend(
                                config["groupId"]
                                    .as_str()
                                    .map(|group| format!("group {}", group.trim()))
                                    .filter(|group| group != "group "),
                            );
                            scope.extend(
                                list("allowedGroups")
                                    .into_iter()
                                    .map(|group| format!("group {group}")),
                            );
                            scope
                        }
                    };
                    view.host_configured = config["baseUrl"]
                        .as_str()
                        .is_some_and(|url| !url.trim().is_empty());
                    if !connection.is_usable() {
                        view.problems.push(problem(
                            "connection",
                            true,
                            format!(
                                "The {name} connection '{}' is {}. Enable it under Connections.",
                                connection.name, connection.status
                            ),
                        ));
                    }
                    if connection.credential_ref.is_none() {
                        view.problems.push(problem(
                            "no_credential",
                            true,
                            format!(
                                "The {name} connection '{}' has no credential. Add a token \
                                 under Connections.",
                                connection.name
                            ),
                        ));
                    }
                    if host == CodeHostKind::Gitlab && !view.host_configured {
                        // Nothing is resolved or sent to a host nobody named.
                        view.problems.push(problem(
                            "host_default",
                            true,
                            "The GitLab connection sets no baseUrl. ORBIT does not fall \
                             back to the public gitlab.com for work under a completion \
                             policy: set the API URL of your instance on the connection \
                             (for gitlab.com: https://gitlab.com/api/v4).",
                        ));
                        view.permission.detail =
                            "Not checked: the connection names no host.".into();
                    } else {
                        // Named before it is resolved: a host that cannot be used is the
                        // one a person has to recognise.
                        if let Ok(base) = crate::team_outcomes::api_base(&source.provider, config) {
                            view.host =
                                crate::team_outcomes::instance_origin(&source.provider, &base);
                            if !view.host_configured {
                                // GitHub.com is the connected default; it is said, not
                                // assumed in silence.
                                view.problems.push(problem(
                                    "host_default",
                                    false,
                                    format!(
                                        "The connection sets no baseUrl, so ORBIT uses the \
                                         public {base}. Set the API URL on the connection if \
                                         this is not GitHub.com."
                                    ),
                                ));
                            }
                        }
                        match crate::team_outcomes::connector_for_team(
                            &state,
                            &team,
                            source,
                            connection_id,
                        )
                        .await
                        {
                            Err(error) => view.problems.push(problem(
                                "host",
                                true,
                                format!("The {name} host cannot be used: {error}."),
                            )),
                            Ok(connector) => {
                                if crate::gitlab_profile::qualifies(&connector, source, None).await
                                {
                                    view.verifiable = true;
                                    view.missing_guarantees.clear();
                                    view.problems.retain(|p| p.code != "adapter_guarantees");
                                }
                                view.permission = probe(
                                    host,
                                    &connector.client,
                                    &connector.base_url,
                                    connector.token.as_deref(),
                                    view.target.as_deref(),
                                    (host == CodeHostKind::Gitlab && single.is_none())
                                        .then_some(config),
                                    goal,
                                )
                                .await;
                                match view.permission.status.as_str() {
                                    "sufficient" | "not_checked" | "unknown" => {}
                                    _ => view.problems.push(problem(
                                        "permission",
                                        true,
                                        view.permission.detail.clone(),
                                    )),
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // What the broker would allow the first step's agent.
    let mut harness = def.harness.clone();
    if let Some(step) = def.steps.first() {
        match team_step_spec(&state, auth.org_id, &access, &def, step.agent_id, false).await {
            Ok((agent, spec)) => {
                let names: &[&str] = match host {
                    CodeHostKind::Github => &["issues.get", "repo.push", "pulls.create"],
                    CodeHostKind::Gitlab => &["issues.get", "repo.push", "merge_requests.create"],
                };
                let found = code_host_decisions(
                    &state,
                    auth.org_id,
                    step.agent_id,
                    &spec,
                    host.as_str(),
                    names,
                )
                .await?;
                let read_only = goal == Some(GoalKind::ReadOnly);
                view.capabilities = names
                    .iter()
                    .zip(found.decisions)
                    .map(|(capability, decision)| CapabilityView {
                        capability: (*capability).to_owned(),
                        // An issue-only read is offered no write to the code host.
                        decision: if read_only && *capability != "issues.get" {
                            PolicyDecision::Deny
                        } else {
                            decision
                        },
                    })
                    .collect();
                if !found.bound {
                    view.problems.push(problem(
                        "no_tools",
                        true,
                        format!(
                            "Agent '{}' has no {name} tools: bind the connection to the \
                             agent or add it to the team's connections.",
                            agent.name
                        ),
                    ));
                }
                harness =
                    harness.or_else(|| spec.harness.as_ref().map(|h| h.kind.as_str().to_owned()));
                if harness.is_none() {
                    harness = state
                        .default_harness()
                        .await?
                        .map(|kind| kind.as_str().to_owned());
                }
                if harness.as_deref() == Some("mock") {
                    view.problems.push(problem(
                        "mock_harness",
                        false,
                        format!(
                            "Agent '{}' runs on the mock harness: it reads the issue and \
                             changes nothing, whatever the policy asks.",
                            agent.name
                        ),
                    ));
                }
            }
            Err(error) => view
                .problems
                .push(problem("agent", true, error.message.clone())),
        }
    }

    // A variable of the team that would hand the harness a credential (#703).
    if let Some(goal) = goal {
        let policy = crate::broker_only::RunPolicy {
            host,
            version,
            goal,
            connection_id: source.connection_id.unwrap_or_else(Uuid::nil),
        };
        let names =
            super::worker_api::team_env_names(&state, auth.org_id, &def.env_mapping_ids).await?;
        if let Err(error) = crate::broker_only::refuse_names(
            &policy,
            names.iter().map(String::as_str),
            "An environment mapping of the team",
        ) {
            view.problems
                .push(problem("team_environment", true, error.message));
        } else if let Some(name) = super::worker_api::team_env_connection_variable(
            &state,
            auth.org_id,
            &def.env_mapping_ids,
            host.as_str(),
        )
        .await?
        {
            view.problems.push(problem(
                "team_environment",
                true,
                crate::broker_only::connection_variable(
                    &policy,
                    &name,
                    "An environment mapping of the team",
                )
                .message,
            ));
        }
    }

    // The workers, as the claim would see them.
    let first_agent = match def.steps.first() {
        Some(step) => match state.store.get_agent(auth.org_id, step.agent_id).await {
            Ok(agent) => Some(agent),
            Err(StoreError::NotFound(_)) => None,
            Err(error) => return Err(error.into()),
        },
        None => None,
    };
    let refusal = |profile: &WorkerProfile| setup_refusal(profile, first_agent.as_ref());
    let runs_other_harness = |harnesses: &[String]| {
        harness
            .as_ref()
            .filter(|harness| !harnesses.contains(harness))
            .map(|harness| format!("does not run the {harness} harness"))
    };
    let mut setups = Setups::default();
    let now = chrono::Utc::now();
    for worker in state.store.list_worker_heartbeats(auth.org_id).await? {
        let profile = match worker.profile_id {
            Some(id) => setups.profile(&state, auth.org_id, id).await?,
            None => None,
        };
        // As in the list of workers: a setup is described to those who may see it.
        let visible = match &profile {
            Some(setup) => {
                access.can_view(setup.owner_user_id, setup.owner_team_id, &setup.visibility)
            }
            None => access.is_privileged(),
        };
        let declared: Option<WorkerGuarantees> = worker
            .guarantees
            .clone()
            .and_then(|value| serde_json::from_value(value).ok());
        let credited = match (&declared, &profile) {
            (Some(_), Some(profile)) => {
                let hands_out = setups.hands_out(&state, profile).await?;
                crate::broker_only::credited(declared.as_ref(), |host| hands_out.contains(&host))
            }
            _ => declared.clone(),
        };
        let not_served = if worker.single_run {
            Some("was started for one other run".to_owned())
        } else {
            match (&profile, worker.profile_id) {
                (Some(profile), _) => {
                    runs_other_harness(std::slice::from_ref(&profile.harness_kind))
                        .or_else(|| refusal(profile).map(str::to_owned))
                }
                (None, Some(_)) => Some("belongs to a worker setup that is gone".to_owned()),
                (None, None) => runs_other_harness(&worker.harnesses),
            }
        };
        let hands_out = declared.is_some()
            && crate::broker_only::missing(&requirement, declared.as_ref())
                != crate::broker_only::missing(&requirement, credited.as_ref());
        let missing_guarantees: Vec<String> =
            crate::broker_only::missing(&requirement, credited.as_ref())
                .iter()
                .map(|entry| {
                    entry
                        .split_once(':')
                        .map_or(entry.as_str(), |(_, name)| name)
                        .to_owned()
                })
                .collect();
        let missing_tools: Vec<String> = runtimes
            .iter()
            .filter(|tool| !worker.tools.0.iter().any(|found| &found.slug == *tool))
            .cloned()
            .collect();
        let live = super::catalog::worker_is_live(&worker, now);
        let isolation: Vec<orbit_contracts::IsolationFinding> = worker
            .isolation
            .clone()
            .filter(|_| visible)
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        view.workers.push(WorkerReadiness {
            eligible: live
                && not_served.is_none()
                && missing_guarantees.is_empty()
                && missing_tools.is_empty(),
            not_served,
            worker_id: worker.worker_id,
            version: worker.version,
            live,
            profile: profile.filter(|_| visible).map(|profile| profile.name),
            missing_guarantees,
            declaration: WorkerGuarantees::age(declared.as_ref()),
            missing_tools,
            isolation: isolation
                .into_iter()
                .filter(|finding| finding.code_hosts.iter().any(|h| h == host.as_str()))
                .collect(),
            profile_hands_out_token: hands_out && visible,
        });
    }
    view.workers
        .sort_by_key(|worker| (!worker.eligible, !worker.live, worker.worker_id.clone()));
    if !view.workers.iter().any(|worker| worker.eligible) {
        // A team that starts its own workers needs none online, when they can be started.
        let own_setup = match def.worker_profile_id.filter(|_| def.auto_launch) {
            Some(id) if state.launcher_url.is_some() && state.launcher_token.is_some() => {
                setups.profile(&state, auth.org_id, id).await?
            }
            _ => None,
        };
        let starts_its_own = match own_setup {
            Some(profile) => {
                profile.enabled
                    && runs_other_harness(std::slice::from_ref(&profile.harness_kind)).is_none()
                    && (goal.is_none()
                        || !setups.hands_out(&state, &profile).await?.contains(&host))
            }
            None => false,
        };
        let live: Vec<&WorkerReadiness> = view.workers.iter().filter(|w| w.live).collect();
        let message = match live.first() {
            _ if starts_its_own => {
                "No worker is waiting for this work. ORBIT starts a worker for each step from \
                 the team's worker setup."
                    .to_owned()
            }
            None => "No worker is online. Launch one from Workers.".to_owned(),
            Some(closest) => {
                let mut why = Vec::new();
                why.extend(closest.not_served.clone());
                if !closest.missing_guarantees.is_empty() {
                    why.push(format!(
                        "does not guarantee {}",
                        closest.missing_guarantees.join(", ")
                    ));
                }
                if !closest.missing_tools.is_empty() {
                    why.push(format!("lacks {}", closest.missing_tools.join(", ")));
                }
                format!(
                    "No online worker may take this work: {} {}. The work waits until one \
                     can; Workers shows what each worker declared and found.",
                    closest.worker_id,
                    why.join(" and ")
                )
            }
        };
        view.problems
            .push(problem("no_worker", !starts_its_own, message));
    }
    if view
        .host
        .as_deref()
        .is_some_and(|origin| PUBLIC_HOSTS.contains(&origin))
        && view.host_configured
    {
        view.problems.push(problem(
            "public_host",
            false,
            format!(
                "The connection points at the public {}.",
                view.host.as_deref().unwrap_or_default()
            ),
        ));
    }
    view.ready = !view.problems.iter().any(|problem| problem.blocking);
    Ok(Json(view))
}

/// Worker setups and what each hands its harness, read once for all their workers.
#[derive(Default)]
struct Setups {
    profiles: HashMap<Uuid, Option<WorkerProfile>>,
    hands_out: HashMap<Uuid, Vec<CodeHostKind>>,
}

impl Setups {
    async fn profile(
        &mut self,
        state: &AppState,
        org: Uuid,
        id: Uuid,
    ) -> Result<Option<WorkerProfile>, ApiError> {
        if let Some(profile) = self.profiles.get(&id) {
            return Ok(profile.clone());
        }
        let profile = match state.store.get_worker_profile(org, id).await {
            Ok(profile) => Some(profile),
            Err(StoreError::NotFound(_)) => None,
            Err(error) => return Err(error.into()),
        };
        self.profiles.insert(id, profile.clone());
        Ok(profile)
    }

    async fn hands_out(
        &mut self,
        state: &AppState,
        profile: &WorkerProfile,
    ) -> Result<Vec<CodeHostKind>, ApiError> {
        if let Some(hosts) = self.hands_out.get(&profile.id) {
            return Ok(hosts.clone());
        }
        let hosts = super::worker_api::profile_hands_out(state, Some(profile)).await?;
        self.hands_out.insert(profile.id, hosts.clone());
        Ok(hosts)
    }
}

/// Why the claim gives the workers of a setup nothing of this agent's work.
fn setup_refusal(
    profile: &WorkerProfile,
    agent: Option<&orbit_store::Agent>,
) -> Option<&'static str> {
    if !profile.enabled {
        return Some("belongs to a worker setup that is turned off");
    }
    let agents = super::worker_api::profile_agent_ids(profile);
    let serves = !super::worker_api::profile_serves_no_agent(profile)
        && agent.is_none_or(|agent| {
            (agents.is_empty() || agents.contains(&agent.id))
                && (agent.visibility == "org"
                    || (agent.owner_team_id.is_some()
                        && agent.owner_team_id == profile.owner_team_id))
        });
    (!serves).then_some("belongs to a worker setup that does not serve the team's first agent")
}

/// What the code host says the credential may do on the source's repository or
/// project. One `GET`; nothing is written to find out.
///
/// GitLab's answer is read as its API documents it (`permissions.project_access`
/// and `permissions.group_access`, each with an `access_level`); that reading has
/// not been checked against a live GitLab instance.
async fn probe(
    host: CodeHostKind,
    client: &orbit_security::GuardedHttp,
    base: &str,
    token: Option<&str>,
    target: Option<&str>,
    group_scope: Option<&serde_json::Value>,
    goal: Option<GoalKind>,
) -> PermissionView {
    let name = crate::broker_only::host_name(host);
    let view = |status: &str, access: Option<String>, detail: String| PermissionView {
        status: status.into(),
        access,
        detail,
    };
    let Some(target) = target.map(str::trim).filter(|target| !target.is_empty()) else {
        return view("not_checked", None, "No target is configured.".into());
    };
    let group = group_scope.is_some();
    if let Some(config) = group_scope {
        if target
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
            || !crate::work_sources::connection_allows_group(config, target)
        {
            return view(
                "refused",
                None,
                "Choose a valid GitLab group allowed by this connection.".into(),
            );
        }
    }
    let Some(token) = token else {
        return view(
            "not_checked",
            None,
            "The connection has no credential.".into(),
        );
    };
    let writes = goal == Some(GoalKind::TestedChange);
    let request = match host {
        CodeHostKind::Github => client
            .request(reqwest::Method::GET, format!("{base}/repos/{target}"))
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json"),
        CodeHostKind::Gitlab if group => client
            .request(
                reqwest::Method::GET,
                format!(
                    "{base}/groups/{}",
                    crate::work_sources::encode_segment(target)
                ),
            )
            .header("PRIVATE-TOKEN", token),
        CodeHostKind::Gitlab => client
            .request(
                reqwest::Method::GET,
                format!(
                    "{base}/projects/{}",
                    crate::work_sources::encode_segment(target)
                ),
            )
            .header("PRIVATE-TOKEN", token),
    }
    .header(reqwest::header::USER_AGENT, "orbit-agent-platform");
    let response = match request.send().await {
        Ok(response) => response,
        Err(_) => {
            return view(
                "unreadable",
                None,
                format!(
                    "{name} did not answer at {base}. Check the connection's baseUrl and \
                     that the API can reach it."
                ),
            )
        }
    };
    let status = response.status().as_u16();
    match status {
        200 => {}
        401 => {
            return view(
                "refused",
                None,
                format!(
                    "{name} refused the credential (401). It may be revoked or expired: \
                     replace the token on the connection."
                ),
            )
        }
        403 | 404 => {
            return view(
                "refused",
                None,
                format!(
                    "The credential cannot see {target} on {name} ({status}). Grant it \
                     access to that {}, or correct the path on the work source.",
                    if group {
                        "group"
                    } else if host == CodeHostKind::Gitlab {
                        "project"
                    } else {
                        "repository"
                    }
                ),
            )
        }
        other => {
            return view(
                "unreadable",
                None,
                format!("{name} answered {other} for {target}. Nothing is known about access."),
            )
        }
    }
    let body: serde_json::Value = match orbit_security::body::json(response).await {
        Err(error @ BodyError::TooLarge) => {
            return view("unreadable", None, format!("{name}: {error}."))
        }
        body => body.unwrap_or_default(),
    };
    if group {
        let id = body["id"].as_u64().filter(|id| *id > 0);
        let path = body["full_path"].as_str().filter(|path| !path.is_empty());
        let matches = match (id, path) {
            (Some(id), Some(_)) if target.bytes().all(|b| b.is_ascii_digit()) => {
                target.parse::<u64>() == Ok(id)
            }
            (Some(_), Some(path)) => path.eq_ignore_ascii_case(target),
            _ => false,
        };
        if !matches {
            return view(
                "unreadable",
                None,
                "GitLab did not confirm the requested group identity.".into(),
            );
        }
        return view("unknown", Some("Group visible".into()), "The group is visible. Project access is unknown until each project is checked when its item starts.".into());
    }
    match host {
        CodeHostKind::Github => {
            let permissions = &body["permissions"];
            let (Some(pull), Some(push)) =
                (permissions["pull"].as_bool(), permissions["push"].as_bool())
            else {
                return view(
                    "unknown",
                    None,
                    "GitHub did not report what this credential may do on the repository.".into(),
                );
            };
            let access = if push {
                "push"
            } else if pull {
                "pull"
            } else {
                "none"
            };
            let enough = if writes { push } else { pull };
            view(
                if enough { "sufficient" } else { "insufficient" },
                Some(access.into()),
                if enough {
                    format!("GitHub reports {access} access to {target}.")
                } else {
                    format!(
                        "GitHub reports {access} access to {target}; this work needs {}. \
                         Give the credential that access.",
                        if writes { "push" } else { "pull" }
                    )
                },
            )
        }
        CodeHostKind::Gitlab => {
            let level = ["project_access", "group_access"]
                .iter()
                .filter_map(|key| body["permissions"][key]["access_level"].as_u64())
                .max();
            let Some(level) = level else {
                return view(
                    "unknown",
                    None,
                    "GitLab did not report an access level for this credential on the project."
                        .into(),
                );
            };
            // Developer (30) pushes branches and opens merge requests; Reporter (20)
            // reads issues and lets the control plane label and comment on them.
            let needed = if writes { 30 } else { 20 };
            let role = |level: u64| match level {
                50.. => "Owner",
                40..=49 => "Maintainer",
                30..=39 => "Developer",
                20..=29 => "Reporter",
                10..=19 => "Guest",
                _ => "no",
            };
            let enough = level >= needed;
            view(
                if enough { "sufficient" } else { "insufficient" },
                Some(format!("{} ({level})", role(level))),
                if enough {
                    format!("GitLab reports {} access to {target}.", role(level))
                } else {
                    format!(
                        "GitLab reports {} access to {target}; this work needs {}. Give the \
                         token's user that role on the project or its group.",
                        role(level),
                        role(needed)
                    )
                },
            )
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_known_check_names_a_runtime_workers_report() {
        for id in ["node-test-v1", "cargo-test-v1", "python-unittest-v1"] {
            let runtime = orbit_contracts::checks::runtime(id).unwrap();
            assert!(
                orbit_contracts::KNOWN_WORKER_TOOLS
                    .iter()
                    .any(|tool| tool.slug == runtime),
                "{id} needs {runtime}"
            );
        }
        assert_eq!(orbit_contracts::checks::runtime("unknown-v9"), None);
    }
}
