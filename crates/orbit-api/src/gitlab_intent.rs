//! The frozen intent of a queue-started GitLab run (#695, ADR 0020).
//!
//! A GitLab work source with a completion policy gets a version 2 delivery binding
//! when its item starts: the project as the instance knows it (id and path), the
//! issue, the goal, the policy's hash, the attempt and the connection. The project is
//! read from GitLab with the source's own connection; nothing is taken from the item's
//! payload. An item whose project cannot be resolved does not start: it is never run
//! as if it had no policy.
use orbit_contracts::binding::DeliveryBinding;
use orbit_domain::completion::GithubCompletionPolicy;
use orbit_domain::work::{CodeHost, CodeHostKind, RepositoryRef};
use orbit_store::team_queue::TeamQueueItem;
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;
use crate::work_sources::WorkSourceDefinition;

/// Resolve the item's project and freeze the binding of `attempt`.
pub(crate) async fn freeze(
    state: &AppState,
    team: &orbit_store::AgentTeam,
    source: &WorkSourceDefinition,
    policy: &GithubCompletionPolicy,
    item: &TeamQueueItem,
    payload: &serde_json::Value,
    attempt: Uuid,
) -> Result<(DeliveryBinding, bool), ApiError> {
    let refuse = |why: String| {
        ApiError::bad_request(format!(
            "The completion policy cannot be frozen for this item: {why}"
        ))
    };
    let connection_id = source
        .connection_id
        .ok_or_else(|| refuse("the work source has no GitLab connection".into()))?;
    let project = item
        .external_key
        .rsplit_once('#')
        .map(|(project, _)| project.trim())
        .filter(|project| !project.is_empty())
        .ok_or_else(|| refuse("the item does not name its project and issue".into()))?;
    // A verified run names its instance (#703). Without a `baseUrl` the public
    // gitlab.com would be used, which is far more often a self-managed instance
    // nobody named than what was meant, and it would be sent the credential. Checked
    // before anything is resolved or sent.
    let named = crate::work_sources::work_source_connection(state, team, connection_id)
        .await
        .map_err(|error| refuse(error.to_string()))?
        .config["baseUrl"]
        .as_str()
        .is_some_and(|url| !url.trim().is_empty());
    if !named {
        return Err(refuse(
            "the GitLab connection sets no baseUrl. Set the API URL of your instance on \
             the connection (for gitlab.com: https://gitlab.com/api/v4)"
                .into(),
        ));
    }
    let connector = crate::team_outcomes::connector_for_team(state, team, source, connection_id)
        .await
        .map_err(|error| refuse(error.to_string()))?;
    // The rule every other use of the source's credential follows: the source's own
    // project, or a project of its group, inside the connection's allowlist.
    if !crate::work_sources::work_source_allows_target(
        source,
        &connector.connection_config,
        project,
    ) {
        return Err(refuse(format!(
            "project {project} is outside the work source or its connection's allowlist"
        )));
    }
    let (id, path) = crate::work_sources::get_gitlab_project(
        &connector.client,
        &connector.base_url,
        connector.token.as_deref(),
        project,
    )
    .await
    .map_err(|error| {
        // GitLab said no (not found, no access): the item cannot start as it is. No
        // answer, or a failure of GitLab's own, says nothing about the project: the
        // item stays queued and is tried again, within its attempts.
        if error.is::<crate::work_sources::ProviderRefusal>() {
            // A refused credential is the one answer with a fix on the connection.
            let hint = if error.to_string().contains("401") {
                ". GitLab refused the credential: if the token was revoked or expired, \
                 replace it on the connection"
            } else {
                ""
            };
            refuse(format!(
                "project {project} could not be resolved ({error}){hint}"
            ))
        } else {
            ApiError::upstream_unavailable(format!(
                "The completion policy cannot be frozen yet: project {project} could not be \
                 read ({error})"
            ))
        }
    })?;
    // A group source lists by path. The project GitLab returns for that path must
    // still be one of the group's, and still allowed, under the name it has now.
    if !project.eq_ignore_ascii_case(&path)
        && !crate::work_sources::connection_allows_target(&connector.connection_config, &path)
    {
        return Err(refuse(format!(
            "project {path} is outside the connection's allowlist"
        )));
    }
    let instance = CodeHost::from_api_base(CodeHostKind::Gitlab, &connector.base_url)
        .map_err(|error| refuse(error.into()))?;
    let repository =
        RepositoryRef::new(instance, Some(id), &path).map_err(|error| refuse(error.into()))?;
    let binding = DeliveryBinding::freeze(
        team.org_id,
        repository,
        &item.external_key,
        item.repository.as_deref(),
        payload.get("repository").and_then(|value| value.as_str()),
        policy,
        attempt,
        connection_id,
    )
    .map_err(|error| refuse(error.into()))?;
    let qualified = crate::gitlab_profile::qualifies(&connector, source, Some(&binding)).await;
    Ok((binding, qualified))
}
