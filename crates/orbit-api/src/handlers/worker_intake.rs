//! Intake over the worker API (#743, ADR 0024): how a reader in the execution plane holds
//! a source and hands over what it read. Workers have no database access.
//!
//! Who may do this is one rule: a source is read by the workers of its profile, under a
//! lease that was granted to their token. `orbit_store::intake` checks it, for a batch
//! under the lock that admits it.

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use orbit_contracts::intake::{
    Admission, Admitted, Batch, Lease, LeaseGrant, LeaseRef, LeaseRenewal, LeaseRequest,
    LeaseStatus, Place, Unavailable, INTAKE_LEASE_SECONDS,
};
use orbit_store::intake::IntakeWorker;
use uuid::Uuid;

use super::worker_api::{active_profile, lease_worker_id};
use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::state::AppState;
use crate::worker_auth::WorkerAuth;

async fn reader(state: &AppState, auth: &WorkerAuth) -> Result<IntakeWorker, ApiError> {
    // A disabled profile reads nothing.
    let profile = active_profile(state, auth).await?;
    Ok(IntakeWorker {
        org_id: auth.org_id,
        token_id: auth.token_id,
        profile_id: profile.map(|profile| profile.id),
    })
}

/// Nothing is known to be stored. The reader tries again.
fn unavailable(_: Unavailable) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "intake_unavailable",
        "intake could not answer; try again",
    )
}

/// Ask to read a source. 409 while another reader holds it.
pub async fn acquire(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(source): Path<Uuid>,
    ApiJson(body): ApiJson<LeaseRequest>,
) -> Result<Json<LeaseGrant>, ApiError> {
    let worker_id = lease_worker_id(&body.worker_id)?;
    let reader = reader(&state, &auth).await?;
    let (lease, version) = state
        .store
        .acquire_intake_lease(&reader, source, worker_id, INTAKE_LEASE_SECONDS)
        .await?
        .ok_or_else(|| ApiError::conflict("another worker reads this source"))?;
    tracing::info!(%source, worker = %worker_id, generation = lease.generation,
        "intake lease granted");
    Ok(Json(LeaseGrant {
        tenant: lease.tenant,
        generation: lease.generation,
        version,
        lease_seconds: INTAKE_LEASE_SECONDS,
    }))
}

pub async fn renew(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(source): Path<Uuid>,
    ApiJson(body): ApiJson<LeaseRenewal>,
) -> Result<Json<LeaseStatus>, ApiError> {
    let reader = reader(&state, &auth).await?;
    let held = state
        .store
        .renew_intake_lease(
            &reader,
            source,
            body.generation,
            INTAKE_LEASE_SECONDS,
            body.caught_up,
        )
        .await?;
    Ok(Json(LeaseStatus {
        held,
        lease_seconds: INTAKE_LEASE_SECONDS,
    }))
}

/// Idempotent; a generation that is not the current one releases nothing.
pub async fn release(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(source): Path<Uuid>,
    ApiJson(body): ApiJson<LeaseRef>,
) -> Result<StatusCode, ApiError> {
    let reader = reader(&state, &auth).await?;
    state
        .store
        .release_intake_lease(&reader, source, body.generation)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Where the holder of this lease goes on.
pub async fn checkpoint(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(source): Path<Uuid>,
    Query(query): Query<LeaseRef>,
) -> Result<Json<Place>, ApiError> {
    let reader = reader(&state, &auth).await?;
    let lease = Lease {
        tenant: auth.org_id,
        source,
        generation: query.generation,
    };
    let place = state
        .store
        .intake_for_worker(reader)
        .checkpoint(&lease)
        .await
        .map_err(unavailable)?;
    Ok(Json(place))
}

/// Admit one batch. Every answer of admission is a 200: whether the records are safe is in
/// the body, and an error status means that nothing is known.
///
/// The body is read as it came. [`ApiJson`] refuses a request with a NUL in any text,
/// which one payload would turn into a source that never moves on; intake stores it.
pub async fn admit(
    State(state): State<AppState>,
    auth: WorkerAuth,
    body: Bytes,
) -> Result<Json<Admitted>, ApiError> {
    let reader = reader(&state, &auth).await?;
    let value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::bad_request("the batch is not valid JSON"))?;
    let batch = match Batch::parse(&value) {
        Ok(batch) => batch,
        Err(refusal) => return Ok(Json(Admitted::Refused(refusal))),
    };
    let source = batch.source;
    let answer = state
        .store
        .intake_for_worker(reader)
        .admit(batch)
        .await
        .map_err(unavailable)?;
    if let Admitted::Refused(refusal) = &answer {
        tracing::warn!(%source, %refusal, "an intake batch was refused");
    }
    Ok(Json(answer))
}

pub async fn deployment(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(source): Path<Uuid>,
    ApiJson(body): ApiJson<orbit_contracts::operations::readiness::ObservationLease>,
) -> Result<Json<orbit_contracts::operations::readiness::Target>, ApiError> {
    let worker = reader(&state, &auth).await?;
    let target = state
        .store
        .deployment_target(&worker, source, &body)
        .await?;
    let (id, version) = state
        .store
        .deployment_version(worker.org_id, source)
        .await?;
    let (_, active) =
        crate::responsibilities::occurrence_decision(&state, worker.org_id, id, version).await?;
    if active.is_none() {
        return Err(ApiError::forbidden("observation authority withdrawn"));
    }
    Ok(Json(target))
}

use orbit_contracts::operations::investigation::{permitted, Attempt, Claim, Delivery};

async fn diagnosis_authority(
    state: &AppState,
    auth: &WorkerAuth,
    source: Uuid,
    generation: u64,
) -> Result<IntakeWorker, ApiError> {
    let worker = reader(state, auth).await?;
    let probe = orbit_contracts::operations::readiness::ObservationLease {
        generation,
        failure: None,
    };
    state
        .store
        .deployment_target(&worker, source, &probe)
        .await?;
    let (id, version) = state
        .store
        .deployment_version(worker.org_id, source)
        .await?;
    let (_, active) =
        crate::responsibilities::occurrence_decision(state, worker.org_id, id, version).await?;
    if !active.as_ref().is_some_and(permitted) {
        return Err(ApiError::forbidden("diagnostic scope denied"));
    }
    Ok(worker)
}

pub async fn claim_diagnosis(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(source): Path<Uuid>,
    ApiJson(body): ApiJson<Claim>,
) -> Result<Json<Option<Attempt>>, ApiError> {
    let w = diagnosis_authority(&state, &auth, source, body.generation).await?;
    Ok(Json(state.store.claim_diagnosis(&w, source, &body).await?))
}

pub async fn deliver_diagnosis(
    State(state): State<AppState>,
    auth: WorkerAuth,
    Path(source): Path<Uuid>,
    ApiJson(body): ApiJson<Delivery>,
) -> Result<Json<Uuid>, ApiError> {
    let w = diagnosis_authority(&state, &auth, source, body.generation).await?;
    Ok(Json(
        state.store.deliver_diagnosis(&w, source, &body).await?,
    ))
}
