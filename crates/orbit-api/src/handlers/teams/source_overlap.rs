//! Guard apparently overlapping sources on different API addresses at save time.
//! Ownership at dispatch remains authoritative for racing saves and stored teams.
use super::*;
use crate::work_sources::{encode_segment, group_includes_project, work_source_allows_target};
use orbit_store::Connection;

fn target(s: &WorkSourceDefinition) -> Option<&str> {
    (if s.provider == "github" {
        &s.repository
    } else {
        &s.project
    })
    .as_deref()
    .map(str::trim)
    .filter(|v| !v.is_empty())
}

fn overlaps(a: &WorkSourceDefinition, b: &WorkSourceDefinition) -> bool {
    if a.provider != b.provider {
        return false;
    }
    match (target(a), target(b)) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        (Some(x), None) => group_includes_project(b, x, false),
        (None, Some(y)) => group_includes_project(a, y, false),
        (None, None) => {
            let group = |s: &WorkSourceDefinition| {
                s.group_id
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .trim_matches('/')
                    .to_ascii_lowercase()
                    + "/"
            };
            let (x, y) = (group(a), group(b));
            x.starts_with(&y) || y.starts_with(&x)
        }
    }
}

async fn reported_host(
    state: &AppState,
    s: &WorkSourceDefinition,
    c: &Connection,
    base: &str,
) -> anyhow::Result<String> {
    // Never infer a public GitLab host to perform a credentialed identity check.
    anyhow::ensure!(
        s.provider != "gitlab"
            || c.config["baseUrl"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()),
        "missing host"
    );
    let path = if let Some(name) = target(s) {
        anyhow::ensure!(
            work_source_allows_target(s, &c.config, name),
            "outside scope"
        );
        if s.provider == "github" {
            let (owner, repo) = crate::work_sources::github_repo_segments(name)?;
            anyhow::ensure!(
                ![owner, repo].iter().any(|part| matches!(*part, "." | "..")),
                "invalid repository"
            );
            format!("repos/{}/{}", encode_segment(owner), encode_segment(repo))
        } else {
            anyhow::ensure!(!matches!(name, "." | ".."), "invalid project");
            format!("projects/{}", encode_segment(name))
        }
    } else {
        let group = s
            .group_id
            .as_deref()
            .unwrap_or_default()
            .trim()
            .trim_matches('/');
        anyhow::ensure!(
            !group.is_empty() && group != "." && group != "..",
            "missing group"
        );
        anyhow::ensure!(
            crate::work_sources::connection_allows_group(&c.config, group),
            "outside scope"
        );
        format!("groups/{}", encode_segment(group))
    };
    orbit_security::check_outbound_url(base, &state.outbound)
        .await
        .map_err(anyhow::Error::msg)?;
    let client = orbit_security::guarded_client_with_policy(
        std::time::Duration::from_secs(5),
        state.outbound.clone(),
    );
    // Never ask anonymously for a connection that names a credential the secret store
    // no longer has.
    let credential = match &c.credential_ref {
        Some(reference) => Some(
            state
                .store
                .get_secret_value(reference)
                .await?
                .ok_or_else(|| anyhow::anyhow!("credential is missing"))?,
        ),
        None => None,
    };
    let body = crate::work_sources::http_json(
        &client,
        reqwest::Method::GET,
        &format!("{base}/{path}"),
        credential.as_ref().map(|s| s.expose()),
        None,
        &s.provider,
    )
    .await?;
    let field = if s.provider == "github" {
        "html_url"
    } else {
        "web_url"
    };
    let url = reqwest::Url::parse(body[field].as_str().unwrap_or_default())?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && body["id"].as_u64().unwrap_or_default() > 0,
        "unknown source"
    );
    Ok(format!(
        "{}:{}",
        url.host_str().unwrap_or_default(),
        url.port().unwrap_or_default()
    ))
}

pub(super) async fn validate(
    state: &AppState,
    access: &crate::access::AccessScope,
    editing: Option<Uuid>,
    source: &WorkSourceDefinition,
    current: &Connection,
) -> anyhow::Result<()> {
    let base = crate::team_outcomes::api_base(&source.provider, &current.config)?;
    let mut checked = std::collections::HashSet::new();
    let mut host = None;
    for team in state
        .store
        .list_agent_teams_with_enabled_work_source(Some(current.org_id))
        .await?
    {
        if Some(team.id) == editing {
            continue;
        }
        if team.definition["workSource"]["provider"] != source.provider {
            continue;
        }
        let other: WorkSourceDefinition =
            serde_json::from_value(team.definition["workSource"].clone())?;
        let Some(id) = other.connection_id else {
            continue;
        };
        if id == current.id || !overlaps(source, &other) || !checked.insert(id) {
            continue;
        }
        let row = state
            .store
            .get_connection_with_connector(current.org_id, id)
            .await?;
        let c = row.connection;
        let other_base = crate::team_outcomes::api_base(&other.provider, &c.config)?;
        if base == other_base {
            continue;
        }
        anyhow::ensure!(
            row.connector_slug == source.provider
                && c.is_usable()
                && access.can_view(c.owner_user_id, c.owner_team_id, &c.visibility)
                && access.can_use(c.owner_user_id, c.owner_team_id, &c.visibility),
            "cannot verify"
        );
        if host.is_none() {
            host = Some(reported_host(state, source, current, &base).await?);
        }
        let other_host = reported_host(state, &other, &c, &other_base).await?;
        anyhow::ensure!(host.as_ref() != Some(&other_host), "overlap");
    }
    Ok(())
}
