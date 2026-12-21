//! Demo data: see what was seeded and remove it in one action.

use axum::extract::State;
use axum::Extension;
use axum::Json;
use serde::Serialize;
use uuid::Uuid;

use orbit_security::{AuthContext, Permission};
use orbit_store::StoreError;

use crate::audit;
use crate::demo::DemoRecord;
use crate::error::ApiError;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DemoResource {
    pub id: Uuid,
    pub name: String,
}

/// The seeded demo rows that still exist.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DemoData {
    /// Demo agents or connections exist.
    pub present: bool,
    pub agents: Vec<DemoResource>,
    pub connections: Vec<DemoResource>,
}

/// What a removal did.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DemoRemoval {
    pub removed_agents: Vec<DemoResource>,
    pub removed_connections: Vec<DemoResource>,
    /// Demo connections that stay because something that is not demo data uses them.
    pub kept_connections: Vec<DemoResource>,
}

/// The recorded demo rows of the caller's organization that are still there. Rows a
/// person already deleted one by one are left out.
async fn existing(
    state: &AppState,
    auth: &AuthContext,
) -> Result<(Option<DemoRecord>, DemoData), ApiError> {
    let record = DemoRecord::load(&state.store, auth.org_id).await?;
    let mut data = DemoData {
        present: false,
        agents: Vec::new(),
        connections: Vec::new(),
    };
    if let Some(record) = &record {
        for id in &record.agent_ids {
            match state.store.get_agent(auth.org_id, *id).await {
                Ok(agent) => data.agents.push(DemoResource {
                    id: agent.id,
                    name: agent.name,
                }),
                Err(StoreError::NotFound(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
        for id in &record.connection_ids {
            match state.store.get_connection(auth.org_id, *id).await {
                Ok(connection) => data.connections.push(DemoResource {
                    id: connection.id,
                    name: connection.name,
                }),
                Err(StoreError::NotFound(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    data.present = !data.agents.is_empty() || !data.connections.is_empty();
    Ok((record, data))
}

#[utoipa::path(get, path = "/api/v1/settings/demo", tag = "settings", responses((status = 200, body = DemoData)))]
pub async fn get_demo(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<DemoData>, ApiError> {
    auth.require(Permission::SettingsRead)?;
    Ok(Json(existing(&state, &auth).await?.1))
}

/// Remove the seeded demo agents, with their runs, approvals and triggers, and the
/// seeded demo connection. Nothing else is touched: removal goes by the ids recorded
/// when the demo was seeded.
#[utoipa::path(delete, path = "/api/v1/settings/demo", tag = "settings", responses((status = 200, body = DemoRemoval), (status = 409, description = "A demo agent has an active run, or something that is not demo data uses it; `details` lists what (path `usedBy`). Nothing was removed.", body = crate::error::ErrorEnvelope)))]
pub async fn delete_demo(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<DemoRemoval>, ApiError> {
    auth.require(Permission::SettingsWrite)?;
    // The removal deletes agents and a connection, so it needs what deleting them needs.
    auth.require(Permission::AgentsWrite)?;
    auth.require(Permission::ConnectionsWrite)?;
    let (record, data) = existing(&state, &auth).await?;
    let mut removal = DemoRemoval {
        removed_agents: Vec::new(),
        removed_connections: Vec::new(),
        kept_connections: Vec::new(),
    };
    let Some(mut record) = record else {
        return Ok(Json(removal));
    };

    // All or nothing for the agents: a run that waits for an approval, or a team that
    // uses a demo agent, stops the removal before anything is deleted.
    for agent in &data.agents {
        if let Err(error) = state.store.check_delete_agent(auth.org_id, agent.id).await {
            let mut error = ApiError::from(error);
            if error.status() == axum::http::StatusCode::CONFLICT {
                error.message = format!(
                    "The demo agent '{}' cannot be removed yet. {} Nothing was removed.",
                    agent.name, error.message
                );
            }
            return Err(error);
        }
    }
    // A run can start between the check and the delete. What was removed before such a
    // failure is still written to the audit log.
    let outcome = remove(&state, &auth, &mut record, data, &mut removal).await;
    audit::record(
        &state,
        &auth,
        "settings.demo.removed",
        Some("platform_setting"),
        None,
        serde_json::json!({
            "agents": removal.removed_agents.iter().map(|agent| &agent.name).collect::<Vec<_>>(),
            "connections": removal.removed_connections.iter().map(|c| &c.name).collect::<Vec<_>>(),
            "keptConnections": removal.kept_connections.iter().map(|c| &c.name).collect::<Vec<_>>(),
            "complete": outcome.is_ok(),
        }),
    )
    .await;
    outcome?;
    Ok(Json(removal))
}

async fn remove(
    state: &AppState,
    auth: &AuthContext,
    record: &mut DemoRecord,
    data: DemoData,
    removal: &mut DemoRemoval,
) -> Result<(), ApiError> {
    for agent in data.agents {
        state.store.delete_agent(auth.org_id, agent.id).await?;
        record.agent_ids.retain(|id| *id != agent.id);
        record
            .save(&state.store, auth.org_id, Some(auth.user_id))
            .await?;
        removal.removed_agents.push(agent);
    }
    record.agent_ids.clear();

    // The connection goes last: the demo agents were its users. An agent a person
    // bound to it is not demo data, so the connection then stays.
    for connection in data.connections {
        match state
            .store
            .delete_connection(auth.org_id, connection.id)
            .await
        {
            Ok(()) => {
                record.connection_ids.retain(|id| *id != connection.id);
                removal.removed_connections.push(connection);
            }
            Err(StoreError::InUse { .. }) => removal.kept_connections.push(connection),
            Err(error) => return Err(error.into()),
        }
    }
    record
        .connection_ids
        .retain(|id| removal.kept_connections.iter().any(|kept| kept.id == *id));
    // The record stays as a marker: a restart must not seed the demo again.
    record.removed = true;
    record
        .save(&state.store, auth.org_id, Some(auth.user_id))
        .await?;
    Ok(())
}
