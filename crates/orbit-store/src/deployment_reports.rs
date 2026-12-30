//! Admission and internal delivery use the same source lock as observation.
//! A retry can only acknowledge the exact artifact already in the owner's inbox.
use crate::{intake::IntakeWorker, Store, StoreError, StoreResult};
use orbit_contracts::operations::investigation::{Attempt, Claim, Delivery, RESOURCES};
use orbit_domain::canonical_checksum;
use serde_json::{json, Value};
use sqlx::{types::Json, Postgres, Transaction};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Current {
    incident_id: Uuid,
    owner_id: Uuid,
    attempts: i32,
    worker: String,
    eligible_since: chrono::DateTime<chrono::Utc>,
    observed_at: chrono::DateTime<chrono::Utc>,
    counts: Json<orbit_contracts::operations::readiness::Readiness>,
    max_attempts: i32,
    ready: bool,
}

async fn current(
    tx: &mut Transaction<'_, Postgres>,
    w: &IntakeWorker,
    source: Uuid,
    generation: u64,
) -> StoreResult<Option<Current>> {
    // Do not wait behind another observer and then read an obsolete snapshot.
    let locked:Option<Uuid>=sqlx::query_scalar("SELECT id FROM intake_sources
       WHERE id=$1 AND org_id=$2 AND worker_profile_id=$3 AND generation=$4 AND lease_token_id=$5 FOR UPDATE")
       .bind(source).bind(w.org_id).bind(w.profile_id).bind(generation as i64).bind(w.token_id)
       .fetch_optional(&mut **tx).await?;
    if locked.is_none() {
        return Ok(None);
    }
    Ok(sqlx::query_as("SELECT q.incident_id,q.owner_id,q.attempts,s.holder AS worker,
        greatest(d.fault_at,s.resumed_at,duty.updated_at) AS eligible_since,
        to_timestamp((r.payload->'window'->>'at')::bigint) AS observed_at,r.payload->'readiness' AS counts,
        least(3,(v.spec->'budgets'->>'attemptsPerOccurrence')::integer) AS max_attempts,
        NOT EXISTS (SELECT FROM deployment_attempts a WHERE a.incident_id=i.id
          AND a.started_at>clock_timestamp()-interval '30 seconds') AS ready
       FROM active_deployment_duties d JOIN intake_sources s ON s.id=d.source_id
       JOIN responsibilities duty ON duty.id=d.responsibility_id
       JOIN connections c ON c.id=d.connection_id
       JOIN responsibility_versions v ON v.responsibility_id=d.responsibility_id AND v.version=d.version
       JOIN incidents i ON i.source_id=d.source_id
       JOIN intake_openings o ON o.source_id=i.source_id AND o.key=i.key AND o.occurrence=i.occurrence
       JOIN intake_records r ON r.source_id=i.source_id AND r.key=i.key
       JOIN deployment_investigations q ON q.incident_id=i.id
       WHERE s.id=$1 AND s.lease_until>clock_timestamp()
       AND c.config->'allowedResources' @> $2::jsonb
       AND q.reason='sustained_failure' AND q.deadline>clock_timestamp()
       AND o.closed_at IS NULL AND r.present AND r.attention
       AND r.changed_at>clock_timestamp()-interval '10 seconds'
       AND (r.payload->'window'->>'at')::bigint>=extract(epoch from clock_timestamp())-10
       AND greatest(d.fault_at,s.resumed_at,duty.updated_at)<r.changed_at
       AND NOT EXISTS(SELECT FROM deployment_reports WHERE incident_id=i.id)
       FOR UPDATE OF q FOR SHARE OF duty").bind(source).bind(Json(RESOURCES)).fetch_optional(&mut **tx).await?)
}

impl Store {
    pub async fn claim_diagnosis(
        &self,
        w: &IntakeWorker,
        source: Uuid,
        claim: &Claim,
    ) -> StoreResult<Option<Attempt>> {
        if !claim.build.valid() {
            return Err(StoreError::Invalid("invalid worker build".into()));
        }
        let mut tx = self.pool.begin().await?;
        let Some(row) = current(&mut tx, w, source, claim.generation).await? else {
            return Ok(None);
        };
        if !row.ready || row.attempts >= row.max_attempts {
            return Ok(None);
        }
        let run = Attempt {
            incident: row.incident_id,
            attempt: Uuid::now_v7(),
            counts: row.counts.0,
            observed_at: row.observed_at,
        };
        sqlx::query("INSERT INTO deployment_attempts(id,incident_id,number,generation,worker_token_id,worker_id,build,observation)
          VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(run.attempt).bind(run.incident).bind(row.attempts+1).bind(claim.generation as i64)
        .bind(w.token_id).bind(row.worker).bind(Json(&claim.build)).bind(Json(&run)).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE deployment_investigations SET attempts=attempts+1 WHERE incident_id=$1",
        )
        .bind(run.incident)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(run))
    }

    pub async fn deliver_diagnosis(
        &self,
        w: &IntakeWorker,
        source: Uuid,
        delivery: &Delivery,
    ) -> StoreResult<Uuid> {
        let mut tx = self.pool.begin().await?;
        let stale = || StoreError::Conflict("inactive or superseded diagnosis".into());
        let row = current(&mut tx, w, source, delivery.generation).await?;
        let digest = canonical_checksum(&(delivery.attempt, &delivery.evidence, &delivery.report));
        let prior: Option<Uuid> = sqlx::query_scalar(
            "SELECT b.receipt_id FROM deployment_inbox b
        JOIN deployment_attempts a USING(incident_id) JOIN incidents i ON i.id=b.incident_id
        JOIN deployment_reports r ON r.attempt_id=a.id WHERE a.id=$1 AND a.worker_token_id=$2
        AND i.org_id=$3 AND i.source_id=$4 AND b.digest=$5 AND a.generation=$6",
        )
        .bind(delivery.attempt)
        .bind(w.token_id)
        .bind(w.org_id)
        .bind(source)
        .bind(&digest)
        .bind(delivery.generation as i64)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = prior {
            return Ok(id);
        }
        let row = row.ok_or_else(stale)?;
        let (Json(run),): (Json<Attempt>,) = sqlx::query_as(
            "SELECT observation FROM deployment_attempts
       WHERE incident_id=$1 AND id=$2 AND number=$3 AND generation=$4 AND worker_token_id=$5
         AND started_at>$6 AND started_at>clock_timestamp()-interval '30 seconds'",
        )
        .bind(row.incident_id)
        .bind(delivery.attempt)
        .bind(row.attempts)
        .bind(delivery.generation as i64)
        .bind(w.token_id)
        .bind(row.eligible_since)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(stale)?;
        if row.counts.generation != run.counts.generation
            || delivery.evidence.report(&run).as_ref() != Some(&delivery.report)
        {
            return Err(StoreError::Invalid(
                "diagnosis does not match observation".into(),
            ));
        }
        sqlx::query("INSERT INTO deployment_reports(incident_id,attempt_id,evidence,report) VALUES($1,$2,$3,$4)")
        .bind(run.incident).bind(run.attempt).bind(Json(&delivery.evidence)).bind(Json(&delivery.report))
        .execute(&mut *tx).await?;
        let receipt=sqlx::query_scalar("INSERT INTO deployment_inbox(incident_id,recipient_id,digest) VALUES($1,$2,$3) RETURNING receipt_id")
        .bind(run.incident).bind(row.owner_id).bind(digest).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(receipt)
    }

    pub async fn diagnosis_receipt(&self, org: Uuid, id: Uuid) -> StoreResult<Value> {
        use orbit_contracts::{artifact::Report, operations::investigation::Evidence};
        let (mut value,Json(evidence),Json(report),attempt):(Value,Json<Evidence>,Json<Report>,Uuid)=sqlx::query_as(
      "SELECT jsonb_build_object('runId',i.id,'attemptId',a.id,'source',i.source_id,'targetUid',i.key,
        'collector','readiness.v1','worker',a.worker_id,'declaredBuild',a.build,'observation',a.observation,
        'receiptId',b.receipt_id,'recipientId',b.recipient_id,'acceptedAt',b.accepted_at,'digest',b.digest),
        r.evidence,r.report,a.id FROM incidents i JOIN deployment_reports r ON r.incident_id=i.id
        JOIN deployment_attempts a ON a.id=r.attempt_id JOIN deployment_inbox b ON b.incident_id=i.id
        WHERE i.org_id=$1 AND i.id=$2").bind(org).bind(id).fetch_optional(&self.pool).await?
        .ok_or_else(||StoreError::NotFound("no confirmed report".into()))?;
        if value["digest"] != canonical_checksum(&(attempt, &evidence, &report)) {
            return Err(StoreError::Conflict("receipt mismatch".into()));
        }
        value["evidence"] = json!(evidence);
        value["report"] = json!(report);
        Ok(value)
    }
}
