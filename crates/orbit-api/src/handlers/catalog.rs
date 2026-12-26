use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use serde::Serialize;
use uuid::Uuid;

use orbit_contracts::{validate_provider_config, HarnessDescriptor, ProviderKind};
use orbit_domain::{HarnessKind, ImplementationStatus};
use orbit_security::{new_secret_ref, AuthContext, Permission, SecretValue};

use crate::audit;
use crate::dto::{
    parse_provider_kind, ConnectionView, ConnectorView, CreateConnectionRequest,
    CreateProviderRequest, HarnessHealthView, HarnessView, ProbeProviderRequest,
    ProviderProbeResponse, ProviderTestQuery, ProviderUsage, ProviderView, UpdateConnectionRequest,
    UpdateProviderRequest,
};
use crate::error::ApiError;
use crate::paging::{Page, PageQuery};
use crate::state::AppState;

// ------------------------------------------------------------------- harnesses

#[utoipa::path(get, path = "/api/v1/harnesses", tag = "harnesses", params(PageQuery), responses((status = 200, body = Page<HarnessView>)))]
pub async fn list_harnesses(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<HarnessView>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let rows = state.store.list_harnesses(auth.org_id).await?;
    let heartbeats = state.store.list_worker_heartbeats(auth.org_id).await?;
    let now = chrono::Utc::now();
    let items = rows
        .into_iter()
        .map(|row| {
            let kind = row
                .kind
                .parse::<HarnessKind>()
                .unwrap_or(HarnessKind::Generic);
            let descriptor = state
                .registry
                .get(kind)
                .map(|adapter| adapter.descriptor())
                .unwrap_or_else(|| fallback_descriptor(kind, &row.name, &row.description));
            HarnessView {
                id: row.id,
                kind,
                name: row.name,
                description: row.description,
                enabled: row.enabled,
                implementation_status: row.implementation_status,
                capabilities: row.capabilities,
                descriptor,
                config: row.config,
                health: harness_health(kind, &heartbeats, now),
                updated_at: row.updated_at,
            }
        })
        .collect();
    Ok(Json(Page::from_vec(items, &query, 100)?))
}

/// A worker counts as live for this long after its last heartbeat (as on the Workers
/// page).
pub(crate) const LIVE_WORKER_SECS: i64 = 60;

/// Whether a worker is online: it reported lately and its token still works. A worker
/// without a valid token takes no work, however recent its heartbeat. Stop revokes the
/// token, so a stopped worker is offline at once (#950).
pub(crate) fn worker_is_live(
    worker: &orbit_store::workers::WorkerHeartbeat,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    (now - worker.last_heartbeat_at).num_seconds() < LIVE_WORKER_SECS
        && worker.token_revoked_at.is_none()
        && worker.token_expires_at.is_none_or(|expires| expires > now)
}

/// Harness health from worker heartbeats: `healthy` while at least one live worker with
/// a valid token serves the harness, otherwise `no_workers`.
fn harness_health(
    kind: HarnessKind,
    heartbeats: &[orbit_store::workers::WorkerHeartbeat],
    now: chrono::DateTime<chrono::Utc>,
) -> HarnessHealthView {
    let live: Vec<&orbit_store::workers::WorkerHeartbeat> = heartbeats
        .iter()
        .filter(|worker| worker_is_live(worker, now))
        .filter(|worker| worker.harnesses.iter().any(|name| name == kind.as_str()))
        .collect();
    match live.iter().map(|worker| worker.last_heartbeat_at).max() {
        Some(reported_at) => HarnessHealthView {
            status: "healthy".into(),
            message: Some(match live.len() {
                1 => "1 live worker serves this harness.".to_string(),
                count => format!("{count} live workers serve this harness."),
            }),
            reported_at: Some(reported_at),
        },
        None => HarnessHealthView {
            status: "no_workers".into(),
            message: Some(
                "No live worker serves this harness. Start a worker or launch a worker \
                 profile for it."
                    .into(),
            ),
            reported_at: None,
        },
    }
}

/// A stored harness row with no adapter in this build's registry. Without an adapter it
/// cannot run, so it is reported as planned; the registry descriptors are the only source
/// of an adapter's real status (AGENTS.md rule 6).
fn fallback_descriptor(kind: HarnessKind, name: &str, description: &str) -> HarnessDescriptor {
    HarnessDescriptor {
        kind,
        name: name.to_string(),
        description: description.to_string(),
        capabilities: Default::default(),
        implementation_status: ImplementationStatus::Planned,
        config_schema: serde_json::json!({ "type": "object" }),
        docs_url: None,
    }
}

// ------------------------------------------------------------------- providers

#[utoipa::path(get, path = "/api/v1/providers", tag = "providers", params(PageQuery), responses((status = 200, body = Page<ProviderView>)))]
pub async fn list_providers(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<ProviderView>>, ApiError> {
    auth.require(Permission::ProvidersRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let providers = state
        .store
        .list_providers(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .map(|provider| ProviderView::for_caller(provider, &access))
        .collect();
    Ok(Json(Page::from_vec(providers, &query, 100)?))
}

/// One provider. Refused with 404 when the caller cannot see it, as the list would omit it.
#[utoipa::path(get, path = "/api/v1/providers/{provider_id}", tag = "providers", responses((status = 200, body = ProviderView)))]
pub async fn get_provider(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(provider_id): Path<Uuid>,
) -> Result<Json<ProviderView>, ApiError> {
    auth.require(Permission::ProvidersRead)?;
    let provider = state.store.get_provider(auth.org_id, provider_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_view(
        "provider",
        provider.owner_user_id,
        provider.owner_team_id,
        &provider.visibility,
    )?;
    Ok(Json(ProviderView::for_caller(provider, &access)))
}

/// The agents, agent teams and worker profiles that use the provider: what disabling it
/// stops. Its delete also refuses while a mapping names its stored credential, which this
/// list leaves out. Needs the rights to manage the provider, because the labels name
/// records the caller may not otherwise see.
#[utoipa::path(get, path = "/api/v1/providers/{provider_id}/usage", tag = "providers", responses((status = 200, body = ProviderUsage)))]
pub async fn provider_usage(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(provider_id): Path<Uuid>,
) -> Result<Json<ProviderUsage>, ApiError> {
    auth.require(Permission::ProvidersWrite)?;
    let provider = state.store.get_provider(auth.org_id, provider_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "provider",
        provider.owner_user_id,
        provider.owner_team_id,
        &provider.visibility,
    )?;
    let used_by = state
        .store
        .provider_used_by(auth.org_id, provider_id)
        .await?;
    let truncated = used_by.len() as i64 >= orbit_store::IN_USE_LIMIT;
    Ok(Json(ProviderUsage { used_by, truncated }))
}

#[utoipa::path(post, path = "/api/v1/providers", tag = "providers", params(crate::handlers::sharing::NewItemAccess), request_body = CreateProviderRequest, responses((status = 201, body = ProviderView)))]
pub async fn create_provider(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    new_access: crate::handlers::sharing::NewItemAccess,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateProviderRequest>,
) -> Result<(StatusCode, Json<ProviderView>), ApiError> {
    auth.require(Permission::ProvidersWrite)?;
    let new_access = new_access.checked(&state, &auth).await?;
    let kind = parse_provider_kind(&body.kind).map_err(ApiError::bad_request)?;
    if body.name.trim().is_empty() {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new("name", "provider name is required"),
        ]));
    }
    if let Some(issue) = orbit_domain::name_length_issue("name", &body.name) {
        return Err(ApiError::validation(vec![issue]));
    }
    let mut config = body.config.clone();
    sanitize_provider_config(&mut config);
    let report = validate_provider_config(kind, &config);
    if !report.is_valid() {
        return Err(ApiError::validation(report.issues));
    }
    check_provider_endpoint(kind, &config, &state.outbound).await?;

    let secret_ref = if let Some(credential) = &body.credential {
        if credential.trim().is_empty() {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new("credential", "credential must not be empty"),
            ]));
        }
        let reference = new_secret_ref("provider");
        state
            .store
            .put_secret(
                Some(auth.org_id),
                &reference,
                &SecretValue::new(credential.trim()),
                &format!("provider:{}", body.name.trim()),
            )
            .await?;
        Some(reference)
    } else {
        None
    };

    let provider = match new_access
        .store
        .create_provider(
            auth.org_id,
            Some(auth.user_id),
            body.name.trim(),
            kind.as_str(),
            &config,
            secret_ref.as_deref(),
            body.enabled.unwrap_or(true),
        )
        .await
    {
        Ok(provider) => provider,
        Err(err) => {
            if let Some(reference) = &secret_ref {
                let _ = state.store.delete_secret(reference).await;
            }
            return Err(err.into());
        }
    };

    audit::record(
        &state,
        &auth,
        "provider.created",
        Some("provider"),
        Some(provider.id),
        new_access.audited(serde_json::json!({ "name": provider.name, "kind": provider.kind, "hasCredential": secret_ref.is_some() })),
    )
    .await;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    Ok((
        StatusCode::CREATED,
        Json(ProviderView::for_caller(provider, &access)),
    ))
}

#[utoipa::path(patch, path = "/api/v1/providers/{provider_id}", tag = "providers", request_body = UpdateProviderRequest, responses((status = 200, body = ProviderView)))]
pub async fn update_provider(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(provider_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateProviderRequest>,
) -> Result<Json<ProviderView>, ApiError> {
    auth.require(Permission::ProvidersWrite)?;
    let existing = state.store.get_provider(auth.org_id, provider_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "provider",
        existing.owner_user_id,
        existing.owner_team_id,
        &existing.visibility,
    )?;
    crate::patch::refuse_stale(body.expected_updated_at, existing.updated_at, "provider")?;
    let kind = ProviderKind::parse(&existing.kind)
        .ok_or_else(|| ApiError::internal("provider has an unknown kind"))?;

    if let Some(name) = body.name.as_deref() {
        // An empty name used to be stored as "" (#438).
        if name.trim().is_empty() {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new("name", "provider name is required"),
            ]));
        }
        if let Some(issue) = orbit_domain::name_length_issue("name", name) {
            return Err(ApiError::validation(vec![issue]));
        }
    }
    let config = match body.config {
        Some(mut config) => {
            sanitize_provider_config(&mut config);
            // A header stored before its name was refused may stay as it is.
            let report = orbit_contracts::validate_provider_config_update(
                kind,
                &config,
                Some(&existing.config),
            );
            if !report.is_valid() {
                return Err(ApiError::validation(report.issues));
            }
            check_provider_endpoint(kind, &config, &state.outbound).await?;
            Some(config)
        }
        None => None,
    };

    // A stored credential must never follow an edited endpoint: if the base URL changes,
    // the caller has to supply the credential for the new endpoint in the same request.
    if let (Some(new_config), Some(_)) = (&config, &existing.secret_ref) {
        if body.credential.is_none()
            && normalized_base_url(new_config) != normalized_base_url(&existing.config)
        {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new(
                    "credential",
                    "re-enter the API key when changing the base URL",
                ),
            ]));
        }
    }

    let mut rotation = None;
    let secret_ref = if let Some(credential) = &body.credential {
        if credential.trim().is_empty() {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new("credential", "credential must not be empty"),
            ]));
        }
        // A new reference, swapped in by the update below: overwriting the stored secret
        // in place rotated the key even when the update was then refused.
        let turn = rotation_turn(&state, provider_id).await?;
        let replaced = state
            .store
            .get_provider(auth.org_id, provider_id)
            .await?
            .secret_ref;
        rotation = Some((turn, replaced));
        let reference = new_secret_ref("provider");
        state
            .store
            .put_secret(
                Some(auth.org_id),
                &reference,
                &SecretValue::new(credential.trim()),
                &format!("provider:{}", existing.name),
            )
            .await?;
        Some(reference)
    } else {
        None
    };

    let name = body.name.as_deref().map(str::trim);
    let updated = state
        .store
        .update_provider(
            auth.org_id,
            provider_id,
            name,
            config.as_ref(),
            secret_ref.as_deref(),
            body.enabled,
        )
        .await;
    let provider = match updated {
        Ok(provider) => provider,
        Err(error) => {
            // The old credential stays in use; the new one is not left behind.
            if let Some(reference) = &secret_ref {
                let _ = state.store.delete_secret(reference).await;
            }
            if error.is_unique_violation() {
                return Err(ApiError::conflict(format!(
                    "provider '{}' already exists",
                    name.unwrap_or(&existing.name)
                )));
            }
            return Err(error.into());
        }
    };
    if let Some((turn, Some(old))) = rotation {
        retire_secret(&state, auth.org_id, Rotated::Provider(provider_id), &old).await;
        drop(turn);
    }
    audit::record(
        &state,
        &auth,
        "provider.updated",
        Some("provider"),
        Some(provider.id),
        serde_json::json!({ "name": provider.name, "credentialRotated": secret_ref.is_some() }),
    )
    .await;
    Ok(Json(ProviderView::for_caller(provider, &access)))
}

#[utoipa::path(delete, path = "/api/v1/providers/{provider_id}", tag = "providers", responses((status = 204), (status = 409, description = "Refused while agents, agent teams, environment mappings or worker setups use the provider; `details` lists them (path `usedBy`)", body = crate::error::ErrorEnvelope)))]
pub async fn delete_provider(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(provider_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::ProvidersWrite)?;
    let provider = state.store.get_provider(auth.org_id, provider_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "provider",
        provider.owner_user_id,
        provider.owner_team_id,
        &provider.visibility,
    )?;
    state
        .store
        .delete_provider(auth.org_id, provider_id)
        .await?;
    if let Some(reference) = &provider.secret_ref {
        if let Err(err) = state.store.delete_secret(reference).await {
            tracing::warn!(error = %err, "failed to delete provider secret");
        }
    }
    audit::record(
        &state,
        &auth,
        "provider.deleted",
        Some("provider"),
        Some(provider_id),
        serde_json::json!({ "name": provider.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Test a stored provider by listing its models. The outcome is remembered on the provider
/// (`lastTest`). Unless `saveModels=false`, the listed models also replace its catalog.
#[utoipa::path(post, path = "/api/v1/providers/{provider_id}/test", tag = "providers", params(ProviderTestQuery), responses((status = 200, body = ProviderProbeResponse)))]
pub async fn probe_provider(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(provider_id): Path<Uuid>,
    Query(options): Query<ProviderTestQuery>,
) -> Result<Json<ProviderProbeResponse>, ApiError> {
    // Probing sends the stored credential to the provider endpoint and persists the
    // discovered models, so it needs the same rights as editing the provider.
    auth.require(Permission::ProvidersWrite)?;
    let provider = state.store.get_provider(auth.org_id, provider_id).await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "provider",
        provider.owner_user_id,
        provider.owner_team_id,
        &provider.visibility,
    )?;
    let kind = ProviderKind::parse(&provider.kind)
        .ok_or_else(|| ApiError::internal("provider has an unknown kind"))?;
    if kind == ProviderKind::HarnessManaged {
        return Err(ApiError::unsupported(
            "harness-managed providers are authenticated and probed by their harness",
        ));
    }
    let credential = super::stored_credential(
        &state,
        provider.secret_ref.as_deref(),
        &format!("provider '{}'", provider.name),
    )
    .await?;
    let result = probe_endpoint(
        kind,
        &provider.config,
        credential.as_deref(),
        &state.outbound,
    )
    .await;
    state.metrics.provider_probe(kind.as_str(), result.ok);
    // The stored credential went upstream: say who sent it where. The outcome is kept
    // to a flag and a count; the error text is the upstream's and stays out.
    audit::record(
        &state,
        &auth,
        "provider.tested",
        Some("provider"),
        Some(provider_id),
        serde_json::json!({
            "name": provider.name,
            "kind": provider.kind,
            "ok": result.ok,
            "models": result.models.len(),
        }),
    )
    .await;
    if let Err(error) = state
        .store
        .record_provider_test(
            &provider,
            result.ok,
            i64::try_from(result.latency_ms).unwrap_or(i64::MAX),
            i32::try_from(result.models.len()).unwrap_or(i32::MAX),
            result.error.as_deref(),
        )
        .await
    {
        tracing::warn!(%error, "failed to record the provider test result");
    }

    // Persist discovered models so agent/worker selectors can use them without a manual
    // catalog edit. Only `settings.models` is written, and only while the provider still
    // has the endpoint and credential that were probed: an edit saved during the probe
    // keeps its values.
    if options.save_models.unwrap_or(true) && result.ok && !result.models.is_empty() {
        match state
            .store
            .set_probed_provider_models(
                auth.org_id,
                provider_id,
                &provider.config,
                provider.secret_ref.as_deref(),
                &serde_json::json!(result.models),
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => tracing::info!(
                %provider_id,
                "provider changed while it was probed; the probed models were not stored"
            ),
            Err(error) => tracing::warn!(%error, "failed to persist probed provider models"),
        }
    }
    Ok(Json(result))
}

/// Probe an unsaved provider config (create dialog).
#[utoipa::path(post, path = "/api/v1/providers/probe", tag = "providers", request_body = ProbeProviderRequest, responses((status = 200, body = ProviderProbeResponse)))]
pub async fn probe_unsaved(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<ProbeProviderRequest>,
) -> Result<Json<ProviderProbeResponse>, ApiError> {
    auth.require(Permission::ProvidersWrite)?;
    let kind = ProviderKind::parse(&body.kind).ok_or_else(|| {
        ApiError::validation(vec![orbit_domain::ValidationIssue::new(
            "kind",
            "unknown provider kind",
        )])
    })?;
    if kind == ProviderKind::HarnessManaged {
        return Err(ApiError::unsupported(
            "harness-managed providers are authenticated and probed by their harness",
        ));
    }
    let mut config = body.config;
    sanitize_provider_config(&mut config);
    let report = validate_provider_config(kind, &config);
    if !report.is_valid() {
        return Err(ApiError::validation(report.issues));
    }
    // Never persist or log the credential used for this probe.
    let result = probe_endpoint(kind, &config, body.credential.as_deref(), &state.outbound).await;
    state.metrics.provider_probe(kind.as_str(), result.ok);
    Ok(Json(result))
}

async fn probe_endpoint(
    kind: ProviderKind,
    config: &serde_json::Value,
    credential: Option<&str>,
    policy: &orbit_security::OutboundPolicy,
) -> ProviderProbeResponse {
    let base_url = match config.get("baseUrl").and_then(|v| v.as_str()) {
        Some(value) if !value.is_empty() => value,
        _ if kind == ProviderKind::Anthropic => "https://api.anthropic.com/v1",
        _ => "",
    };
    if base_url.is_empty() {
        return ProviderProbeResponse {
            ok: false,
            latency_ms: 0,
            models: vec![],
            error: Some("provider config is missing baseUrl".into()),
        };
    }
    let models_endpoint = config
        .pointer("/compat/modelsEndpoint")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if !models_endpoint {
        return ProviderProbeResponse {
            ok: false,
            latency_ms: 0,
            models: vec![],
            error: Some("provider declares no /models endpoint".into()),
        };
    }
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    if let Err(error) = orbit_security::check_outbound_url(&url, policy).await {
        return ProviderProbeResponse {
            ok: false,
            latency_ms: 0,
            models: vec![],
            error: Some(format!("endpoint refused ({})", error.category())),
        };
    }
    let client = orbit_security::guarded_client_with_policy(
        std::time::Duration::from_secs(10),
        policy.clone(),
    );
    let mut request = client.get(&url);
    if let Some(credential) = credential {
        request = if kind == ProviderKind::Anthropic {
            request
                .header("x-api-key", credential)
                .header("anthropic-version", "2023-06-01")
        } else {
            request.bearer_auth(credential)
        };
    }
    for (name, value) in config
        .get("headers")
        .and_then(|v| v.as_object())
        .into_iter()
        .flatten()
    {
        if let Some(value) = value.as_str() {
            request = request.header(name, value);
        }
    }

    let started = std::time::Instant::now();
    let result = request.send().await;
    let latency_ms = started.elapsed().as_millis() as u64;

    match result {
        Ok(response) if response.status().is_success() => {
            let body = orbit_security::body::json::<serde_json::Value>(response).await;
            if let Err(error @ orbit_security::body::BodyError::TooLarge) = &body {
                return ProviderProbeResponse {
                    ok: false,
                    latency_ms,
                    models: vec![],
                    error: Some(error.to_string()),
                };
            }
            let models: Vec<String> = body
                .ok()
                .and_then(|value| {
                    value.get("data").and_then(|d| d.as_array()).map(|items| {
                        items
                            .iter()
                            .filter_map(|item| {
                                item.get("id")
                                    .and_then(|id| id.as_str())
                                    .map(str::to_string)
                            })
                            .take(200)
                            .collect()
                    })
                })
                .unwrap_or_default();
            ProviderProbeResponse {
                ok: true,
                latency_ms,
                models,
                error: None,
            }
        }
        Ok(response) => ProviderProbeResponse {
            ok: false,
            latency_ms,
            models: vec![],
            error: Some(format!(
                "endpoint returned status {}",
                response.status().as_u16()
            )),
        },
        Err(err) => ProviderProbeResponse {
            ok: false,
            latency_ms,
            models: vec![],
            error: Some(orbit_security::describe_request_error(&err)),
        },
    }
}

pub(crate) fn normalized_base_url(config: &serde_json::Value) -> String {
    config
        .get("baseUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn sanitize_provider_config(config: &mut serde_json::Value) {
    if let Some(object) = config.as_object_mut() {
        // Credentials are never accepted inline; strip accidental secret_ref echoes.
        object.remove("secretRef");
        object.remove("apiKey");
        object.remove("credential");
    }
}

/// #707: in allowlist mode (`ORBIT_OUTBOUND_MODE=allowlist`) a provider is saved only
/// when the endpoint it sends model requests to, default included, passes the outbound
/// policy. The model calls themselves are made by the harness, outside this guard, so
/// this check and NetworkPolicy are what keep them inside. Open mode checks nothing here,
/// as before. A harness-managed provider names no endpoint ORBIT can see.
async fn check_provider_endpoint(
    kind: ProviderKind,
    config: &serde_json::Value,
    policy: &orbit_security::OutboundPolicy,
) -> Result<(), ApiError> {
    if !policy.is_allowlist_only() {
        return Ok(());
    }
    let Some(endpoint) = orbit_contracts::provider_endpoint(kind, config) else {
        return Ok(());
    };
    match orbit_security::check_outbound_url(&endpoint, policy).await {
        Ok(()) => Ok(()),
        Err(error) => Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "baseUrl",
                if config.get("baseUrl").is_none() {
                    format!("set baseUrl: the default endpoint is refused ({error})")
                } else {
                    error.to_string()
                },
            ),
        ])),
    }
}

/// #707: in allowlist mode, a URL field the connector fills from its manifest default
/// when left empty must be set, unless the default's host is itself on the list. Left
/// empty it would send the request, and the credential, to the default (a public host for
/// GitHub, GitLab and X), which the guard would only refuse at use.
fn implicit_endpoint_issues(
    config: &serde_json::Value,
    config_schema: Option<&serde_json::Value>,
    policy: &orbit_security::OutboundPolicy,
) -> Vec<orbit_domain::ValidationIssue> {
    if !policy.is_allowlist_only() {
        return Vec::new();
    }
    let Some(properties) = config_schema
        .and_then(|schema| schema.get("properties"))
        .and_then(|properties| properties.as_object())
    else {
        return Vec::new();
    };
    properties
        .iter()
        .filter_map(|(field, property)| {
            let default = property.get("default")?.as_str()?;
            if !(default.starts_with("http://") || default.starts_with("https://")) {
                return None;
            }
            let set = config
                .get(field)
                .and_then(|value| value.as_str())
                .is_some_and(|value| !value.trim().is_empty());
            (!set && !policy.lists_url(default)).then(|| {
                orbit_domain::ValidationIssue::new(
                    field.as_str(),
                    format!(
                        "set {field}: its default {default} is not on this installation's list of \
                         allowed hosts"
                    ),
                )
            })
        })
        .collect()
}

/// Connection config fields that name an endpoint ORBIT sends the credential to: checked
/// against the outbound policy on save, and a stored credential does not follow an edit
/// of one (#321). Every URL field of a built-in manifest (`connectors.rs`) is listed,
/// including Exchange's `ewsUrl` and S3's `endpoint`.
const CONNECTION_URL_FIELDS: [&str; 6] = [
    "baseUrl",
    "cloneBaseUrl",
    "url",
    "apiServer",
    "ewsUrl",
    "endpoint",
];

/// Connection config fields that limit what agents reach, each a list of entries. Clients
/// skip what is not a non-blank string, and an empty repository list means no limit, so a
/// malformed limit is refused on save instead of being stored and ignored. Every `allowed*`
/// list of a built-in manifest (`connectors.rs`) is listed.
const CONNECTION_LIMIT_FIELDS: [&str; 7] = [
    "allowedRepositories",
    "allowedProjects",
    "allowedGroups",
    "allowedFolders",
    "allowedRecipients",
    "allowedBuckets",
    "allowedResources",
];

/// What the connector itself would refuse at the start of every run of an agent with this
/// connection, on the field that causes it.
fn connector_issue(slug: &str, config: &serde_json::Value) -> Option<(&'static str, String)> {
    let blank = |field: &str| {
        config
            .get(field)
            .and_then(|value| value.as_str())
            .is_none_or(|value| value.trim().is_empty())
    };
    match slug {
        // No default: nothing says that the token is for gitlab.com (ADR 0020).
        "gitlab" if blank("baseUrl") => Some((
            "baseUrl",
            "set baseUrl to the API address of your GitLab, for example \
             https://gitlab.com/api/v4"
                .into(),
        )),
        "s3" => orbit_s3::S3Config::parse(config).err().map(|message| {
            let prefix = message.contains("keyPrefix");
            (if prefix { "keyPrefix" } else { "endpoint" }, message)
        }),
        "exchange" if blank("ewsUrl") => Some(("ewsUrl", "ewsUrl is required".into())),
        "exchange" if blank("mailbox") => Some(("mailbox", "mailbox is required".into())),
        "exchange" => orbit_exchange::Config::parse(config).err().map(|message| {
            let url = message.starts_with("ewsUrl");
            (if url { "ewsUrl" } else { "config" }, message)
        }),
        "kubernetes" => orbit_kubernetes::endpoint_issue(config),
        _ => None,
    }
}

/// `scopes` limit what agents may use, so a name the connector does not have would leave
/// them with nothing. Names that are `stored` already pass.
pub(crate) fn unknown_scopes_issue(
    capabilities: &serde_json::Value,
    scopes: &[String],
    stored: &[String],
) -> Option<orbit_domain::ValidationIssue> {
    let known = |scope: &String| {
        capabilities.as_array().is_some_and(|all| {
            all.iter()
                .any(|capability| capability["id"].as_str() == Some(scope.as_str()))
        })
    };
    let unknown: Vec<&str> = scopes
        .iter()
        .filter(|scope| !stored.contains(scope) && !known(scope))
        .map(String::as_str)
        .collect();
    (!unknown.is_empty()).then(|| {
        orbit_domain::ValidationIssue::new(
            "scopes",
            format!("not a capability of this connector: {}", unknown.join(", ")),
        )
    })
}

fn limit_issues(config: &serde_json::Value) -> Vec<orbit_domain::ValidationIssue> {
    let mut issues = Vec::new();
    for field in CONNECTION_LIMIT_FIELDS {
        let entries = match config.get(field) {
            None | Some(serde_json::Value::Null) => continue,
            Some(serde_json::Value::Array(entries)) => entries.as_slice(),
            // Text, not a list: reported below like a blank entry.
            Some(_) => &[serde_json::Value::Null],
        };
        for entry in entries {
            let message = match entry.as_str().map(str::trim) {
                None | Some("") => "the limit must be a list with one text per entry".to_string(),
                Some(name)
                    if field == "allowedRepositories"
                        && !(name.matches('/').count() == 1
                            && crate::work_sources::checkout_repository_name(name)) =>
                {
                    format!("repository '{name}' must be owner/repo")
                }
                Some(_) => continue,
            };
            issues.push(orbit_domain::ValidationIssue::new(field, message));
        }
    }
    issues
}

/// Validate URL-typed connection config fields against the outbound policy
/// (`ORBIT_OUTBOUND_ALLOW_PRIVATE` / `ORBIT_OUTBOUND_ALLOWED_HOSTS`, read once into
/// `AppState::outbound`), the lists that limit a connection ([`limit_issues`]) and the
/// Kubernetes namespace fields (`defaultNamespace`, `namespaces`), which are spliced into
/// request paths (#391); errors are 422s on the offending field name. A kubeconfig credential's own `server` is checked when the
/// Kubernetes client connects. `connector` is the slug, for what that connector needs to
/// work at all ([`connector_issue`]); `None` leaves that out. `config_schema` is the
/// connector's, for the allowlist-mode rule on defaults ([`implicit_endpoint_issues`]).
pub(crate) async fn validate_connection_config(
    connector: Option<&str>,
    config: &serde_json::Value,
    config_schema: Option<&serde_json::Value>,
    policy: &orbit_security::OutboundPolicy,
) -> Result<(), ApiError> {
    let mut issues = implicit_endpoint_issues(config, config_schema, policy);
    for field in CONNECTION_URL_FIELDS {
        let Some(value) = config.get(field).and_then(|v| v.as_str()) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if let Err(error) = orbit_security::check_outbound_url(value, policy).await {
            issues.push(orbit_domain::ValidationIssue::new(field, error.to_string()));
        }
    }
    // Only the S3 connector has an `endpoint`.
    if !issues.iter().any(|issue| issue.path == "endpoint") {
        if let Some(message) = orbit_s3::S3Config::endpoint_issue(config) {
            issues.push(orbit_domain::ValidationIssue::new("endpoint", message));
        }
    }
    issues.extend(limit_issues(config));
    for (field, message) in orbit_kubernetes::config_issues(config) {
        issues.push(orbit_domain::ValidationIssue::new(field, message));
    }
    if let Some((field, message)) = connector.and_then(|slug| connector_issue(slug, config)) {
        if !issues.iter().any(|issue| issue.path == field) {
            issues.push(orbit_domain::ValidationIssue::new(field, message));
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(issues))
    }
}

// ------------------------------------------------------------------ connectors

#[utoipa::path(get, path = "/api/v1/connectors", tag = "connectors", params(PageQuery), responses((status = 200, body = Page<ConnectorView>)))]
pub async fn list_connectors(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<ConnectorView>>, ApiError> {
    auth.require(Permission::ConnectionsRead)?;
    let connectors = state.store.list_connectors(auth.org_id).await?;
    let items: Vec<ConnectorView> = connectors.into_iter().map(ConnectorView::from).collect();
    Ok(Json(Page::from_vec(items, &query, 100)?))
}

#[utoipa::path(get, path = "/api/v1/connections", tag = "connectors", params(PageQuery), responses((status = 200, body = Page<ConnectionView>)))]
pub async fn list_connections(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<ConnectionView>>, ApiError> {
    auth.require(Permission::ConnectionsRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let rows = state
        .store
        .list_connections(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .map(|row| ConnectionView::for_caller(row, &access))
        .collect();
    Ok(Json(Page::from_vec(rows, &query, 100)?))
}

/// What uses each connection: agents, agent teams, environment mappings, worker profiles
/// and responsibilities, matched as the delete check matches them. Lists only connections the caller
/// can view, names only users the caller can view (and has the read permission for), and
/// counts the rest in `hidden`.
#[utoipa::path(get, path = "/api/v1/connections/usage", tag = "connectors", responses((status = 200, body = Vec<crate::dto::ConnectionUsage>)))]
pub async fn connection_usage(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<Vec<crate::dto::ConnectionUsage>>, ApiError> {
    auth.require(Permission::ConnectionsRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    let visible: std::collections::BTreeSet<Uuid> = state
        .store
        .list_connections(auth.org_id, Some(&access.store_access()))
        .await?
        .into_iter()
        .map(|row| row.connection.id)
        .collect();
    let mut usage: std::collections::BTreeMap<Uuid, crate::dto::ConnectionUsage> =
        std::collections::BTreeMap::new();
    for row in state.store.connection_usage(auth.org_id).await? {
        if !visible.contains(&row.connection_id) {
            continue;
        }
        let entry = usage
            .entry(row.connection_id)
            .or_insert_with(|| crate::dto::ConnectionUsage {
                connection_id: row.connection_id,
                used_by: Vec::new(),
                hidden: 0,
            });
        let permission = match row.kind.as_str() {
            "agent" | "responsibility" => Permission::AgentsRead,
            "environment" => Permission::SettingsRead,
            _ => Permission::HarnessesRead,
        };
        // Responsibilities have no sharing columns: their own read rule applies.
        let viewable = if row.kind == "responsibility" {
            access.is_privileged()
                || row.owner_user_id == Some(access.user_id)
                || !access.team_isolation
        } else {
            access.can_view(row.owner_user_id, row.owner_team_id, &row.visibility)
        };
        if auth.can(permission) && viewable {
            entry.used_by.push(crate::dto::ConnectionUser {
                kind: row.kind,
                id: row.id,
                name: row.name,
                capabilities: row.capabilities,
            });
        } else {
            entry.hidden += 1;
        }
    }
    Ok(Json(usage.into_values().collect()))
}

#[utoipa::path(post, path = "/api/v1/connections", tag = "connectors", params(crate::handlers::sharing::NewItemAccess), request_body = CreateConnectionRequest, responses((status = 201, body = ConnectionView)))]
pub async fn create_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    new_access: crate::handlers::sharing::NewItemAccess,
    crate::extract::ApiJson(body): crate::extract::ApiJson<CreateConnectionRequest>,
) -> Result<(StatusCode, Json<ConnectionView>), ApiError> {
    auth.require(Permission::ConnectionsWrite)?;
    let new_access = new_access.checked(&state, &auth).await?;
    if body.name.trim().is_empty() {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new("name", "connection name is required"),
        ]));
    }
    if let Some(issue) = orbit_domain::name_length_issue("name", &body.name) {
        return Err(ApiError::validation(vec![issue]));
    }
    let connector = state
        .store
        .get_connector_by_slug(auth.org_id, &body.connector_slug)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("connector '{}'", body.connector_slug)))?;
    validate_connection_config(
        Some(&connector.slug),
        &body.config,
        Some(&connector.config_schema),
        &state.outbound,
    )
    .await?;
    if let Some(issue) = unknown_scopes_issue(&connector.capabilities, &body.scopes, &[]) {
        return Err(ApiError::validation(vec![issue]));
    }

    let secret_ref = if let Some(credential) = &body.credential {
        if credential.trim().is_empty() {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new("credential", "credential must not be empty"),
            ]));
        }
        let reference = new_secret_ref("connection");
        state
            .store
            .put_secret(
                Some(auth.org_id),
                &reference,
                &SecretValue::new(credential.trim()),
                &format!("connection:{}", body.name.trim()),
            )
            .await?;
        Some(reference)
    } else {
        None
    };

    let connection = match new_access
        .store
        .create_connection(
            auth.org_id,
            connector.id,
            body.name.trim(),
            &body.config,
            &body.scopes,
            secret_ref.as_deref(),
            Some(auth.user_id),
        )
        .await
    {
        Ok(connection) => connection,
        Err(err) => {
            if let Some(reference) = &secret_ref {
                let _ = state.store.delete_secret(reference).await;
            }
            return Err(err.into());
        }
    };

    let row = state
        .store
        .get_connection_with_connector(auth.org_id, connection.id)
        .await?;
    audit::record(
        &state,
        &auth,
        "connection.created",
        Some("connection"),
        Some(connection.id),
        new_access.audited(serde_json::json!({
            "name": row.connection.name,
            "connector": body.connector_slug,
            "hasCredential": secret_ref.is_some(),
        })),
    )
    .await;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    Ok((
        StatusCode::CREATED,
        Json(ConnectionView::for_caller(row, &access)),
    ))
}

#[utoipa::path(patch, path = "/api/v1/connections/{connection_id}", tag = "connectors", request_body = UpdateConnectionRequest, responses((status = 200, body = ConnectionView)))]
pub async fn update_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(connection_id): Path<Uuid>,
    crate::extract::ApiJson(body): crate::extract::ApiJson<UpdateConnectionRequest>,
) -> Result<Json<ConnectionView>, ApiError> {
    auth.require(Permission::ConnectionsWrite)?;
    let existing = state
        .store
        .get_connection(auth.org_id, connection_id)
        .await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "connection",
        existing.owner_user_id,
        existing.owner_team_id,
        &existing.visibility,
    )?;
    crate::patch::refuse_stale(body.expected_updated_at, existing.updated_at, "connection")?;
    let connector = if body.config.is_some() || body.scopes.is_some() {
        let current = state
            .store
            .get_connection_with_connector(auth.org_id, connection_id)
            .await?;
        state
            .store
            .get_connector_by_slug(auth.org_id, &current.connector_slug)
            .await?
    } else {
        None
    };
    if let (Some(connector), Some(scopes)) = (&connector, &body.scopes) {
        if let Some(issue) = unknown_scopes_issue(&connector.capabilities, scopes, &existing.scopes)
        {
            return Err(ApiError::validation(vec![issue]));
        }
    }
    if let Some(config) = &body.config {
        validate_connection_config(
            // A stored config that never worked can still be sent back with a new name.
            connector
                .as_ref()
                .filter(|_| *config != existing.config)
                .map(|connector| connector.slug.as_str()),
            config,
            connector.as_ref().map(|connector| &connector.config_schema),
            &state.outbound,
        )
        .await?;
        // A stored credential must never follow an edited endpoint (#321), the same rule
        // providers follow: changing a URL field requires the credential for it.
        if existing.credential_ref.is_some() && body.credential.is_none() {
            if let Some(field) = changed_url_field(&existing.config, config) {
                return Err(ApiError::validation(vec![
                    orbit_domain::ValidationIssue::new(
                        "credential",
                        format!("re-enter the credential when changing {field}"),
                    ),
                ]));
            }
        }
    }
    let name = body.name.as_deref().map(str::trim);
    if name.is_some_and(str::is_empty) {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new("name", "name must not be empty"),
        ]));
    }
    if let Some(issue) = name.and_then(|name| orbit_domain::name_length_issue("name", name)) {
        return Err(ApiError::validation(vec![issue]));
    }
    // An empty list means "no limit", so clearing one would widen what agents may do.
    if body.scopes.as_ref().is_some_and(Vec::is_empty) && !existing.scopes.is_empty() {
        return Err(ApiError::validation(vec![
            orbit_domain::ValidationIssue::new(
                "scopes",
                "allow at least one capability; to stop agents from using this connection, remove it from them",
            ),
        ]));
    }
    let mut secret_ref: Option<String> = None;
    let mut rotation = None;
    if let Some(credential) = &body.credential {
        if credential.trim().is_empty() {
            return Err(ApiError::validation(vec![
                orbit_domain::ValidationIssue::new("credential", "credential must not be empty"),
            ]));
        }
        let turn = rotation_turn(&state, connection_id).await?;
        let replaced = state
            .store
            .get_connection(auth.org_id, connection_id)
            .await?
            .credential_ref;
        rotation = Some((turn, replaced));
        let reference = new_secret_ref("connection");
        state
            .store
            .put_secret(
                Some(auth.org_id),
                &reference,
                &SecretValue::new(credential.trim()),
                &format!("connection:{}", name.unwrap_or(&existing.name)),
            )
            .await?;
        secret_ref = Some(reference);
    }
    let updated = match state
        .store
        .update_connection(
            auth.org_id,
            connection_id,
            name,
            body.config.as_ref(),
            body.scopes.as_deref(),
            secret_ref.as_deref(),
        )
        .await
    {
        Ok(updated) => updated,
        Err(error) => {
            // The old credential stays in use; the new one is not left behind.
            if let Some(reference) = &secret_ref {
                let _ = state.store.delete_secret(reference).await;
            }
            if error.is_unique_violation() {
                return Err(ApiError::conflict(format!(
                    "connection '{}' already exists",
                    name.unwrap_or(&existing.name)
                )));
            }
            return Err(error.into());
        }
    };
    if let Some((turn, Some(old))) = rotation {
        retire_secret(
            &state,
            auth.org_id,
            Rotated::Connection(connection_id),
            &old,
        )
        .await;
        drop(turn);
    }
    let row = state
        .store
        .get_connection_with_connector(auth.org_id, updated.id)
        .await?;
    audit::record(
        &state,
        &auth,
        "connection.updated",
        Some("connection"),
        Some(updated.id),
        serde_json::json!({ "name": row.connection.name, "credentialRotated": secret_ref.is_some() }),
    )
    .await;
    Ok(Json(ConnectionView::for_caller(row, &access)))
}

/// A turn at rotating the credential of the provider or connection `id`. Rotations of
/// one credential take turns, from reading the secret they replace until it is retired,
/// so each retires exactly the secret its update replaced; two that read the same one
/// left the other's secret behind, or its aliases on it. The turn is a transaction-scoped
/// advisory lock, released when the returned transaction is dropped. Edits that keep the
/// credential do not take a turn: they leave the reference as it is.
async fn rotation_turn(
    state: &AppState,
    id: Uuid,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, ApiError> {
    let mut turn = state
        .store
        .pool()
        .begin()
        .await
        .map_err(orbit_store::StoreError::from)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('credential:' || $1::text, 0))")
        .bind(id)
        .execute(&mut *turn)
        .await
        .map_err(orbit_store::StoreError::from)?;
    Ok(turn)
}

/// The provider or connection whose credential was rotated.
#[derive(Clone, Copy)]
enum Rotated {
    Provider(Uuid),
    Connection(Uuid),
}

/// Retire a rotated credential's old secret once the new one is in place. Environment
/// mappings and worker profile mappings may alias it through `secretRef` or `secretKey`;
/// they are pointed at the secret the provider or connection holds now, in the same
/// transaction that deletes `old`, so a mapping never names a secret that is gone. The
/// caller holds its [`rotation_turn`], and `old` is what the row held when it took the
/// turn; the row is still locked and read here. If that fails, or the row is gone, the
/// old secret is kept: an aliasing mapping then still resolves (to the old value)
/// instead of failing its runs.
async fn retire_secret(state: &AppState, org_id: Uuid, rotated: Rotated, old: &str) {
    if let Err(error) = repoint_aliases_and_delete(state.store.pool(), org_id, rotated, old).await {
        tracing::warn!(%error, %org_id, "could not retire a rotated secret; it is kept");
    }
}

async fn repoint_aliases_and_delete(
    pool: &sqlx::PgPool,
    org_id: Uuid,
    rotated: Rotated,
    old: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let current: Option<Option<String>> =
        match rotated {
            Rotated::Provider(id) => {
                sqlx::query_scalar(
                    "SELECT secret_ref FROM providers WHERE org_id = $1 AND id = $2 FOR UPDATE",
                )
                .bind(org_id)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
            }
            Rotated::Connection(id) => sqlx::query_scalar(
                "SELECT credential_ref FROM connections WHERE org_id = $1 AND id = $2 FOR UPDATE",
            )
            .bind(org_id)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?,
        };
    let Some(Some(new)) = current else {
        return Ok(());
    };
    if new == old {
        return Ok(());
    }
    // Rewrite `secretRef` and `secretKey` entries equal to $2 in each JSON array of
    // mappings, keeping the order and every other entry as it is.
    for statement in [
        r#"
        UPDATE env_mappings SET mappings = (
            SELECT jsonb_agg(
                CASE WHEN x ->> 'secretKey' = $2
                     THEN jsonb_set(x, '{secretKey}', to_jsonb($3::text)) ELSE x END
                ORDER BY ord)
            FROM (
                SELECT CASE WHEN m ->> 'secretRef' = $2
                            THEN jsonb_set(m, '{secretRef}', to_jsonb($3::text)) ELSE m END AS x,
                       ord
                FROM jsonb_array_elements(mappings) WITH ORDINALITY AS t(m, ord)
            ) entries)
        WHERE org_id = $1 AND jsonb_typeof(mappings) = 'array'
          AND EXISTS (SELECT 1 FROM jsonb_array_elements(mappings) m
                      WHERE $2 IN (m ->> 'secretRef', m ->> 'secretKey'))
        "#,
        r#"
        UPDATE worker_profiles SET env_mappings = (
            SELECT jsonb_agg(
                CASE WHEN x ->> 'secretKey' = $2
                     THEN jsonb_set(x, '{secretKey}', to_jsonb($3::text)) ELSE x END
                ORDER BY ord)
            FROM (
                SELECT CASE WHEN m ->> 'secretRef' = $2
                            THEN jsonb_set(m, '{secretRef}', to_jsonb($3::text)) ELSE m END AS x,
                       ord
                FROM jsonb_array_elements(env_mappings) WITH ORDINALITY AS t(m, ord)
            ) entries)
        WHERE org_id = $1 AND jsonb_typeof(env_mappings) = 'array'
          AND EXISTS (SELECT 1 FROM jsonb_array_elements(env_mappings) m
                      WHERE $2 IN (m ->> 'secretRef', m ->> 'secretKey'))
        "#,
    ] {
        sqlx::query(statement)
            .bind(org_id)
            .bind(old)
            .bind(&new)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM secrets WHERE reference = $1")
        .bind(old)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// The first endpoint field whose value differs between two connection configs, ignoring
/// surrounding whitespace and trailing slashes.
pub(crate) fn changed_url_field(
    before: &serde_json::Value,
    after: &serde_json::Value,
) -> Option<&'static str> {
    let normalized = |config: &serde_json::Value, field: &str| {
        config
            .get(field)
            .and_then(|value| value.as_str())
            .map(|value| value.trim().trim_end_matches('/').to_ascii_lowercase())
            .filter(|value| !value.is_empty())
    };
    CONNECTION_URL_FIELDS
        .into_iter()
        .find(|field| normalized(before, field) != normalized(after, field))
}

#[utoipa::path(delete, path = "/api/v1/connections/{connection_id}", tag = "connectors", responses((status = 204), (status = 409, description = "Refused while agents, agent teams, environment mappings, worker setups or responsibilities use the connection; `details` lists them (path `usedBy`)", body = crate::error::ErrorEnvelope)))]
pub async fn delete_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(connection_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.require(Permission::ConnectionsWrite)?;
    let connection = state
        .store
        .get_connection(auth.org_id, connection_id)
        .await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_manage(
        "connection",
        connection.owner_user_id,
        connection.owner_team_id,
        &connection.visibility,
    )?;
    if let Err(error) = state
        .store
        .delete_connection(auth.org_id, connection_id)
        .await
    {
        // Only administrators can see every named dependant. The usage endpoint
        // provides the caller's filtered list and a count of hidden references.
        if matches!(error, orbit_store::StoreError::InUse { .. }) && !access.is_privileged() {
            return Err(ApiError::conflict("Connection in use. Check connection usage, finish active runs or ask an administrator to remove remaining references."));
        }
        return Err(error.into());
    }
    audit::record(
        &state,
        &auth,
        "connection.deleted",
        Some("connection"),
        Some(connection_id),
        serde_json::json!({ "name": connection.name }),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerView {
    /// Which agents' runs the worker takes: `all` (no worker profile, or a profile for
    /// every agent), `selected` (a profile limited to chosen agents; the profile names
    /// them) or `none` (its profile is disabled). Told for every worker, also one whose
    /// profile the caller cannot see: it names no agent.
    pub agent_scope: String,
    pub worker_id: String,
    pub harnesses: Vec<String>,
    /// Worker build version; absent on legacy workers.
    pub version: Option<String>,
    /// Broker connector kinds the worker advertised.
    pub connectors: Vec<String>,
    /// Command-line tools the worker found on its PATH at startup. Empty for workers that
    /// predate tool reporting.
    pub tools: Vec<orbit_contracts::WorkerToolReport>,
    /// What the worker declared it guarantees per code host (ADR 0020, #703):
    /// `{"version": 2, "codeHosts": {"github": ["check_receipts", …]}}`. Absent for a
    /// worker that declared nothing; such a worker takes no work under a completion
    /// policy. A team's readiness shows what is credited of it. `serves` beside it
    /// lists what else the worker can do for a run (`stores-evidence`, #740).
    #[schema(value_type = Option<Object>)]
    pub guarantees: Option<serde_json::Value>,
    /// Where the worker found a code-host credential within its harness's reach.
    pub isolation: Vec<orbit_contracts::IsolationFinding>,
    pub target: String,
    pub hostname: Option<String>,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub last_heartbeat_at: chrono::DateTime<chrono::Utc>,
    /// The worker reported within the last minute and its token is still valid.
    pub live: bool,
    /// How many more runs it can take now: the limit it reported less the runs it holds.
    /// Absent for a worker that does not report its limit.
    pub free_slots: Option<i64>,
    /// Present when the heartbeat belongs to a worker token.
    pub token_id: Option<Uuid>,
    pub token_name: Option<String>,
    pub profile_id: Option<Uuid>,
    pub token_expires_at: Option<chrono::DateTime<chrono::Utc>>,
    pub token_revoked_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResponse {
    /// False when ORBIT has no probe for this connector. Nothing was contacted and
    /// the connection's status is left as it was.
    pub supported: bool,
    pub ok: bool,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub message: String,
}

#[utoipa::path(post, path = "/api/v1/connections/{connection_id}/test", tag = "connectors", responses((status = 200, body = ConnectionTestResponse)))]
pub async fn test_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(connection_id): Path<Uuid>,
) -> Result<Json<ConnectionTestResponse>, ApiError> {
    // A test sends the stored credential upstream and records the result for everyone,
    // so it needs write permission and use of the connection, not just read (#321).
    auth.require(Permission::ConnectionsWrite)?;
    let row = state
        .store
        .get_connection_with_connector(auth.org_id, connection_id)
        .await?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    access.require_use(
        "connection",
        row.connection.owner_user_id,
        row.connection.owner_team_id,
        &row.connection.visibility,
    )?;
    let credential = super::stored_credential(
        &state,
        row.connection.credential_ref.as_deref(),
        &format!("connection '{}'", row.connection.name),
    )
    .await?;
    let started = std::time::Instant::now();
    let Some((ok, status, message)) = probe_connection(
        &row.connector_slug,
        &row.connection.config,
        credential.as_deref(),
        &state.outbound,
    )
    .await
    else {
        // An untestable connector is not a failed one: do not mark it as an error.
        return Ok(Json(ConnectionTestResponse {
            supported: false,
            ok: false,
            status: None,
            latency_ms: 0,
            message: format!(
                "ORBIT cannot test {} connections yet. The credential is checked the first time an agent uses it.",
                row.connector_name
            ),
        }));
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    // The stored credential went upstream: say who sent it where, without the message,
    // which is the service's own text.
    audit::record(
        &state,
        &auth,
        "connection.tested",
        Some("connection"),
        Some(connection_id),
        serde_json::json!({
            "name": row.connection.name,
            "connector": row.connector_slug,
            "ok": ok,
            "status": status,
        }),
    )
    .await;
    if let Err(error) = state
        .store
        .set_connection_check(&row.connection, ok, &message)
        .await
    {
        tracing::warn!(%connection_id, %error, "could not record connection test result");
    }
    Ok(Json(ConnectionTestResponse {
        supported: true,
        ok,
        status,
        latency_ms,
        message,
    }))
}

/// Contact the service behind a connection. `None` means this connector has no probe.
async fn probe_connection(
    slug: &str,
    config: &serde_json::Value,
    credential: Option<&str>,
    policy: &orbit_security::OutboundPolicy,
) -> Option<(bool, Option<u16>, String)> {
    Some(match slug {
        // The mock connector talks to nothing; a stored connection is always usable.
        "mock" => (
            true,
            None,
            "Mock connector needs no external service".into(),
        ),
        "gitlab" | "github" | "webhook" | "kubernetes" => {
            probe_supported_connection(slug, config, credential, policy).await
        }
        "exchange" => {
            let result = async {
                let client = orbit_exchange::ExchangeClient::from_connection_with_policy(
                    config,
                    credential.map(str::to_string),
                    policy.clone(),
                )?;
                client.test().await.map_err(|error| error.to_string())?;
                Ok::<String, String>("EWS reachable and the mailbox accepted the credential".into())
            }
            .await;
            match result {
                Ok(message) => (true, Some(200), message),
                Err(message) => (false, None, message),
            }
        }
        "s3" => {
            let result = async {
                let (config, credentials) =
                    orbit_s3::S3Config::from_connection(config, credential)?;
                let client = orbit_s3::S3Client::with_policy(config, credentials, policy.clone())?;
                match client.list_buckets().await {
                    Ok(buckets) => Ok(format!(
                        "S3 reachable; {} allowed bucket(s) visible",
                        buckets.len()
                    )),
                    Err(list_error) => {
                        // Many least-privilege credentials can list objects in one bucket
                        // but not enumerate every bucket.
                        let bucket = client.config().default_bucket.clone().or_else(|| {
                            client
                                .config()
                                .allowed_buckets
                                .iter()
                                .find(|bucket| bucket.as_str() != "*")
                                .cloned()
                        });
                        if let Some(bucket) = bucket {
                            client
                                .list_objects(Some(&bucket), None, None)
                                .await
                                .map(|page| {
                                    format!(
                                        "S3 reachable; {} object(s) visible in {bucket}",
                                        page.objects.len()
                                    )
                                })
                                .map_err(|probe| {
                                    format!("{list_error}; bucket probe failed: {probe}")
                                })
                        } else {
                            Err(list_error.message)
                        }
                    }
                }
            }
            .await;
            match result {
                Ok(message) => (true, Some(200), message),
                Err(message) => (false, None, message),
            }
        }
        _ => return None,
    })
}

async fn probe_supported_connection(
    slug: &str,
    config: &serde_json::Value,
    credential: Option<&str>,
    policy: &orbit_security::OutboundPolicy,
) -> (bool, Option<u16>, String) {
    let client = orbit_security::guarded_client_with_policy(
        std::time::Duration::from_secs(10),
        policy.clone(),
    );
    let (url, request) = match slug {
        "gitlab" | "github" => {
            let base = if slug == "github" {
                crate::team_outcomes::api_base(slug, config).unwrap_or_default()
            } else {
                // No default: nothing says that the token is for gitlab.com (ADR 0020).
                let base = config.get("baseUrl").and_then(|value| value.as_str());
                base.unwrap_or("").trim_end_matches('/').to_string()
            };
            if base.is_empty() {
                return (false, None, "connection config is missing baseUrl".into());
            }
            // Public repositories can be read without a token, which `/user` always wants.
            let path = match credential {
                None if slug == "github" => "rate_limit",
                _ => "user",
            };
            let url = format!("{base}/{path}");
            // GitHub requires a User-Agent header; the guarded client does not add one.
            let request = client.get(&url).header("User-Agent", "ORBIT");
            let request = match credential {
                Some(token) if slug == "gitlab" => request.header("PRIVATE-TOKEN", token),
                Some(token) => request.bearer_auth(token),
                None => request,
            };
            (url, request)
        }
        "webhook" => {
            let url = config
                .get("url")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim();
            if url.is_empty() {
                return (false, None, "connection config is missing url".into());
            }
            (url.to_string(), client.head(url))
        }
        "kubernetes" => {
            let config = match orbit_kubernetes::KubernetesClientConfig::from_connection(
                config,
                credential.map(str::to_string),
            ) {
                Ok(config) => config,
                Err(error) => return (false, None, error),
            };
            return match config.test_connection().await {
                Ok(result) => (
                    true,
                    Some(200),
                    result
                        .get("message")
                        .and_then(|value| value.as_str())
                        .unwrap_or("Kubernetes reachable")
                        .to_string(),
                ),
                Err(error) => (false, None, error),
            };
        }
        other => {
            return (
                false,
                None,
                format!("test connection is not implemented for '{other}'"),
            );
        }
    };
    if let Err(error) = orbit_security::check_outbound_url(&url, policy).await {
        return (
            false,
            None,
            format!("endpoint refused ({})", error.category()),
        );
    }
    match request.send().await {
        Ok(response) => {
            let status = response.status();
            let ok = if slug == "webhook" {
                status.is_success()
                    || status.is_redirection()
                    || status == reqwest::StatusCode::METHOD_NOT_ALLOWED
            } else {
                status.is_success()
            };
            (
                ok,
                Some(status.as_u16()),
                if ok {
                    format!("{url} reachable")
                } else {
                    format!("{url} returned {status}")
                },
            )
        }
        Err(error) => (false, None, orbit_security::describe_request_error(&error)),
    }
}

/// One tool a worker profile can add, and whether this installation allows it.
#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerToolView {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub license: String,
    pub risk: orbit_contracts::WorkerToolRisk,
    pub binaries: Vec<String>,
    /// A command pattern worth a "require approval" tool policy rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_approval_regex: Option<String>,
    /// False when the installer's allowlist (`ORBIT_WORKER_TOOLS`) leaves it out.
    pub allowed: bool,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerToolCatalog {
    pub items: Vec<WorkerToolView>,
}

#[utoipa::path(get, path = "/api/v1/worker-tools", tag = "workers", responses((status = 200, body = WorkerToolCatalog)))]
pub async fn list_worker_tools(
    Extension(auth): Extension<AuthContext>,
) -> Result<Json<WorkerToolCatalog>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let policy = orbit_contracts::WorkerToolPolicy::from_env();
    let items = orbit_contracts::WORKER_TOOL_CATALOG
        .iter()
        .map(|tool| WorkerToolView {
            slug: tool.slug.into(),
            name: tool.name.into(),
            description: tool.description.into(),
            version: tool.version.into(),
            license: tool.license.into(),
            risk: tool.risk,
            binaries: tool
                .binaries
                .iter()
                .map(|binary| binary.to_string())
                .collect(),
            suggested_approval_regex: tool.suggested_approval_regex.map(str::to_string),
            allowed: policy.allows(tool),
        })
        .collect();
    Ok(Json(WorkerToolCatalog { items }))
}

/// Workers that reported recently. Like worker tokens, a worker belongs to its token's
/// profile: for a profile the caller cannot see, or no profile unless the caller is an
/// Owner or Admin, the worker is listed for its harnesses, target and liveness only,
/// without its host, token, profile or credential findings.
#[utoipa::path(get, path = "/api/v1/workers", tag = "harnesses", params(PageQuery), responses((status = 200, body = Page<WorkerView>)))]
pub async fn list_workers(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page<WorkerView>>, ApiError> {
    auth.require(Permission::HarnessesRead)?;
    let access = crate::access::AccessScope::load(&state, &auth).await?;
    // Per profile whether the caller sees it, and the claim rule of `worker_api::claim`
    // as one word.
    let profiles: std::collections::HashMap<Uuid, (bool, &'static str)> = state
        .store
        .list_worker_profiles(auth.org_id, None)
        .await?
        .into_iter()
        .map(|profile| {
            let scope = if !profile.enabled {
                "none"
            } else if profile.agent_scope == "selected" {
                "selected"
            } else {
                "all"
            };
            let visible = access.can_view(
                profile.owner_user_id,
                profile.owner_team_id,
                &profile.visibility,
            );
            (profile.id, (visible, scope))
        })
        .collect();
    let now = chrono::Utc::now();
    let mut workers = state.store.list_worker_heartbeats(auth.org_id).await?;
    workers.sort_by_key(|worker| std::cmp::Reverse(worker.last_heartbeat_at));
    let items: Vec<WorkerView> = workers
        .into_iter()
        .map(|worker| {
            let visible = match worker.profile_id {
                Some(id) => profiles.get(&id).is_some_and(|(visible, _)| *visible),
                None => access.is_privileged(),
            };
            (worker, visible)
        })
        .map(|(worker, visible)| WorkerView {
            agent_scope: match worker.profile_id {
                // A profile that no longer exists hands out no session.
                Some(id) => profiles.get(&id).map_or("none", |(_, scope)| scope),
                None => "all",
            }
            .into(),
            live: worker_is_live(&worker, now),
            free_slots: worker
                .capacity
                .map(|capacity| (i64::from(capacity) - worker.held).max(0)),
            worker_id: worker.worker_id,
            harnesses: worker.harnesses,
            version: worker.version,
            connectors: worker.connectors,
            tools: worker.tools.0,
            guarantees: worker.guarantees,
            isolation: worker
                .isolation
                .filter(|_| visible)
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default(),
            target: worker.target,
            hostname: worker.hostname.filter(|_| visible),
            started_at: worker.started_at,
            last_heartbeat_at: worker.last_heartbeat_at,
            token_id: worker.token_id.filter(|_| visible),
            token_name: worker.token_name.filter(|_| visible),
            profile_id: worker.profile_id.filter(|_| visible),
            token_expires_at: worker.token_expires_at.filter(|_| visible),
            token_revoked_at: worker.token_revoked_at.filter(|_| visible),
        })
        .collect();
    Ok(Json(Page::from_vec(items, &query, 100)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A provider that answers with more than ORBIT reads is not a working one, and its
    /// answer does not fill the memory of the API.
    #[tokio::test]
    async fn a_provider_test_reads_no_more_than_the_bound() {
        let base = crate::test_server::oversized().await;
        let policy = orbit_security::OutboundPolicy::new(true, "127.0.0.1");
        let probe = probe_endpoint(
            ProviderKind::OpenAiCompatible,
            &json!({ "baseUrl": base }),
            None,
            &policy,
        )
        .await;
        assert!(!probe.ok);
        let error = probe.error.unwrap();
        assert!(error.contains("larger than 8 MiB"), "{error}");
    }

    /// A GitHub connection without a `baseUrl` is checked where its runs go. The policy
    /// lists no host, so the check ends before it leaves the machine.
    #[tokio::test]
    async fn a_connection_test_uses_the_default_github_address() {
        let policy = orbit_security::OutboundPolicy::new(false, "").allowlist_only();
        for (slug, config, expected) in [
            ("github", json!({}), "endpoint refused"),
            ("github", json!({ "baseUrl": "" }), "missing baseUrl"),
            ("gitlab", json!({}), "missing baseUrl"),
        ] {
            let (ok, _, message) = probe_supported_connection(slug, &config, None, &policy).await;
            assert!(!ok);
            assert!(message.contains(expected), "{slug} {config}: {message}");
        }
    }
}
