//! A single immutable registration connects a version to its source. No observed
//! name, label, event body or agent output can select the duty or its credentials.
use crate::{intake::IntakeWorker, Store, StoreError, StoreResult};
use orbit_contracts::{
    intake::Batch,
    operations::readiness::{descriptor, ObservationLease, Target, Window},
    responsibility::ResponsibilitySpec,
};
use sqlx::{types::Json, Postgres, Transaction};
use uuid::Uuid;

impl Store {
    pub async fn deployment_version(&self, org: Uuid, source: Uuid) -> StoreResult<(Uuid, i32)> {
        sqlx::query_as("SELECT responsibility_id,version FROM active_deployment_duties WHERE org_id=$1 AND source_id=$2")
            .bind(org).bind(source).fetch_optional(&self.pool).await?
            .ok_or_else(||StoreError::NotFound("deployment duty".into()))
    }

    pub async fn bind_deployment(
        &self,
        org: Uuid,
        id: Uuid,
        version: i32,
        profile: Uuid,
    ) -> StoreResult<Uuid> {
        let mut tx = self.pool.begin().await?;
        let (spec,digest):(serde_json::Value,String)=sqlx::query_as(
        "SELECT v.spec,v.digest FROM responsibilities r JOIN responsibility_versions v ON v.responsibility_id=r.id
         WHERE r.org_id=$1 AND r.id=$2 AND r.current_version=$3 AND v.version=$3 AND r.state='active'
         AND EXISTS(SELECT 1 FROM worker_profiles WHERE id=$4 AND org_id=$1) FOR SHARE OF r")
        .bind(org).bind(id).bind(version).bind(profile).fetch_optional(&mut *tx).await?
        .ok_or_else(||StoreError::NotFound("active duty or profile".into()))?;
        let spec = ResponsibilitySpec::parse(&spec)
            .map_err(|_| StoreError::Invalid("invalid duty".into()))?;
        let (source,target)=Target::from_spec(&spec).filter(|_|spec.tenant==org && spec.digest()==digest)
        .ok_or_else(||StoreError::Invalid("require a versioned Deployment health investigation with one scoped connection".into()))?;
        let desc = descriptor();
        let added = sqlx::query(
            "INSERT INTO intake_sources(id,org_id,worker_profile_id,kind,descriptor)
        VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        )
        .bind(source)
        .bind(org)
        .bind(profile)
        .bind(&desc.kind)
        .bind(Json(&desc))
        .execute(&mut *tx)
        .await?;
        if added.rows_affected() == 1 {
            sqlx::query("INSERT INTO deployment_duties(source_id,org_id,responsibility_id,version,profile_id,connection_id,target)
             VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING")
            .bind(source).bind(org).bind(id).bind(version).bind(profile).bind(target.connection).bind(Json(&target)).execute(&mut *tx).await?;
        }
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM active_deployment_duties WHERE source_id=$1 AND org_id=$2 AND responsibility_id=$3 AND version=$4 AND profile_id=$5)")
        .bind(source).bind(org).bind(id).bind(version).bind(profile).fetch_one(&mut *tx).await?;
        if !ok {
            return Err(StoreError::Conflict(
                "source already bound or connection scope denied".into(),
            ));
        }
        tx.commit().await?;
        Ok(source)
    }

    pub async fn deployment_target(
        &self,
        w: &IntakeWorker,
        source: Uuid,
        request: &ObservationLease,
    ) -> StoreResult<Target> {
        let mut tx = self.pool.begin().await?;
        let (target,):(Json<Target>,)=sqlx::query_as(
        "SELECT d.target FROM active_deployment_duties d JOIN intake_sources s ON s.id=d.source_id
         WHERE s.id=$1 AND s.org_id=$2 AND d.profile_id=$3 AND s.lease_token_id=$4 AND s.generation=$5
         AND s.lease_until>clock_timestamp() FOR UPDATE OF s")
        .bind(source).bind(w.org_id).bind(w.profile_id).bind(w.token_id).bind(request.generation as i64)
        .fetch_optional(&mut *tx).await?.ok_or_else(||StoreError::NotFound("active observation lease".into()))?;
        if let Some(fault) = request.failure {
            sqlx::query("UPDATE deployment_duties SET last_fault=$2::jsonb #>> '{}',fault_at=clock_timestamp() WHERE source_id=$1")
            .bind(source).bind(Json(fault)).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(target.0)
    }

    pub async fn deployment_progress(
        &self,
        org: Uuid,
        source: Uuid,
    ) -> StoreResult<serde_json::Value> {
        use orbit_contracts::operations::investigation::{permitted, RESOURCES};
        use serde_json::{json, Value};
        let (mut progress,spec,resources):(Value,Value,Value)=sqlx::query_as("SELECT jsonb_build_object(
            'responsibility',d.responsibility_id,'version',d.version,'sequence',s.sequence,
            'active',EXISTS(SELECT FROM active_deployment_duties a WHERE a.source_id=s.id),
            'checkpoint',jsonb_build_object(
                'sourceVersion',s.version,'sequence',s.sequence,'hasPosition',s.position IS NOT NULL,
                'dutyState',duty.state,'sourcePaused',s.paused_at IS NOT NULL,
                'leaseUntil',s.lease_until,'caughtUpAt',s.caught_up_at,'resumedAt',s.resumed_at,
                'lastGapAt',(SELECT max(recorded_at) FROM intake_gaps WHERE source_id=s.id),
                'rejections',(SELECT count(*) FROM intake_rejections WHERE source_id=s.id),
                'lastRejectionAt',(SELECT max(rejected_at) FROM intake_rejections WHERE source_id=s.id)),
            'lastSample',s.last_admitted_at,'lastFailure',d.last_fault,'failureAt',d.fault_at,
            'stale',(s.paused_at IS NOT NULL OR s.lease_until IS NULL OR s.lease_until<=now() OR s.last_admitted_at IS NULL
                OR s.last_admitted_at<now()-interval '10 seconds' OR greatest(d.fault_at,s.resumed_at,duty.updated_at)>=s.last_admitted_at),
            'gaps',(SELECT count(*) FROM intake_gaps WHERE source_id=s.id),
            'history',coalesce((SELECT jsonb_agg(x) FROM (SELECT incident_id,owner_id,reason,deadline,attempts,admitted_at,
                (SELECT i.occurrence FROM incidents i WHERE i.id=incident_id) AS occurrence,
                (SELECT prior.id FROM incidents i JOIN incidents prior
                    ON prior.org_id=i.org_id AND prior.source_id=i.source_id AND prior.key=i.key
                    AND prior.occurrence=i.occurrence-1 WHERE i.id=incident_id) AS previous_incident_id
            FROM deployment_investigations WHERE source_id=s.id ORDER BY admitted_at DESC LIMIT 50)x),'[]'))
            ,v.spec,coalesce(c.config->'allowedResources','[]'::jsonb)
            FROM deployment_duties d JOIN intake_sources s ON s.id=d.source_id
            JOIN responsibilities duty ON duty.id=d.responsibility_id
            JOIN responsibility_versions v ON v.responsibility_id=d.responsibility_id AND v.version=d.version
            LEFT JOIN connections c ON c.id=d.connection_id AND c.org_id=d.org_id
            WHERE s.org_id=$1 AND s.id=$2")
        .bind(org).bind(source).fetch_optional(&self.pool).await?.ok_or_else(||StoreError::NotFound("deployment duty".into()))?;
        // A retired or superseded source cannot establish current health
        // even while its final lease and sample are within their time limits.
        if progress["active"] != true {
            progress["stale"] = json!(true);
        }
        // These are static prerequisites, not proof a worker or its live RBAC is ready.
        // Return only known resource names, never the connection or version itself.
        let missing: Vec<_> = RESOURCES
            .into_iter()
            .filter(|name| {
                !resources
                    .as_array()
                    .is_some_and(|list| list.iter().any(|r| r == *name))
            })
            .collect();
        progress["diagnosis"] = json!({
            "dutyPermitted": ResponsibilitySpec::parse(&spec).is_ok_and(|s| permitted(&s)),
            "missingResources": missing,
        });
        Ok(progress)
    }
}

pub(crate) async fn accepts(
    tx: &mut Transaction<'_, Postgres>,
    batch: &Batch,
) -> StoreResult<bool> {
    let row: Option<(Json<Target>, Option<Json<Window>>, bool)> = sqlx::query_as(
        "SELECT d.target,r.payload->'window',s.lease_until>clock_timestamp() AND EXISTS(
         SELECT FROM active_deployment_duties a WHERE a.source_id=s.id)
     FROM deployment_duties d JOIN intake_sources s ON s.id=d.source_id
     LEFT JOIN intake_records r ON r.source_id=s.id AND r.key=d.target->>'uid' WHERE s.id=$1",
    )
    .bind(batch.source)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.is_none_or(|(target, previous, live)| {
        live && target.accepts(batch, previous.map(|w| w.0), chrono::Utc::now().timestamp())
    }))
}

pub(crate) async fn enqueue(tx: &mut Transaction<'_, Postgres>, source: Uuid) -> StoreResult<()> {
    sqlx::query("INSERT INTO deployment_investigations(incident_id,source_id,owner_id,reason,deadline)
    SELECT i.id,d.source_id,d.owner_user_id,
      CASE WHEN EXISTS(SELECT FROM deployment_investigations p WHERE p.source_id=d.source_id
                AND p.reason='sustained_failure' AND p.admitted_at>now()-interval '300 seconds') THEN 'cooldown'
           WHEN (SELECT count(*) FROM deployment_investigations p WHERE p.source_id=d.source_id
                AND p.reason='sustained_failure' AND p.admitted_at>now()-interval '24 hours')>=d.daily_limit THEN 'budget_exhausted'
           ELSE 'sustained_failure' END,clock_timestamp()+interval '180 seconds'
    FROM active_deployment_duties d JOIN incidents i USING(source_id)
    JOIN intake_openings o USING(source_id,key,occurrence)
    WHERE d.source_id=$1 AND o.closed_at IS NULL ON CONFLICT DO NOTHING")
    .bind(source).execute(&mut **tx).await?;
    Ok(())
}

/// Only registered, non-retired identities on the requested connection.
/// Multiple UIDs can share a name during replacement. Never guess which is live.
#[derive(serde::Serialize, utoipa::ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentAssessment {
    pub source: Uuid,
    pub uid: String,
    pub active: bool,
    pub fresh: bool,
    pub observed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub available: Option<i64>,
    pub desired: Option<i64>,
    pub last_failure: Option<String>,
    pub incident: Option<Uuid>,
    pub reason: Option<String>,
}

impl Store {
    pub async fn deployment_assessment(
        &self,
        org: Uuid,
        connection: Uuid,
        namespace: &str,
        name: &str,
    ) -> StoreResult<Option<DeploymentAssessment>> {
        let rows = sqlx::query_as(
            "SELECT d.source_id AS source,d.target->>'uid' AS uid,a.source_id IS NOT NULL AS active,
               coalesce(a.source_id IS NOT NULL AND s.lease_until>clock_timestamp()
                  AND greatest(d.fault_at,s.resumed_at,duty.updated_at)<r.changed_at
                  AND r.present AND to_timestamp((r.payload->'window'->>'at')::bigint)
                      >=clock_timestamp()-interval '10 seconds',false) AS fresh,
               to_timestamp((r.payload->'window'->>'at')::bigint) AS observed_at,
               (r.payload->'readiness'->>'available')::bigint AS available,
               (r.payload->'readiness'->>'desired')::bigint AS desired,
               d.last_fault AS last_failure,q.incident_id AS incident,q.reason
             FROM deployment_duties d
             JOIN responsibilities duty ON duty.id=d.responsibility_id
             JOIN intake_sources s ON s.id=d.source_id AND s.org_id=d.org_id
             LEFT JOIN active_deployment_duties a ON a.source_id=d.source_id
             LEFT JOIN intake_records r ON r.source_id=d.source_id AND r.key=d.target->>'uid'
             LEFT JOIN LATERAL (
                 SELECT incident_id,reason FROM deployment_investigations
                 WHERE source_id=d.source_id ORDER BY admitted_at DESC,incident_id DESC LIMIT 1
             ) q ON true
             WHERE d.org_id=$1 AND d.connection_id=$2 AND d.released_at IS NULL
               AND d.target->>'namespace'=$3 AND d.target->>'name'=$4 LIMIT 2")
             .bind(org).bind(connection).bind(namespace).bind(name).fetch_all(&self.pool).await?;
        if rows.len() > 1 {
            return Err(StoreError::Conflict(
                "multiple registered Deployment UIDs; review incident history".into(),
            ));
        }
        Ok(rows.into_iter().next())
    }
}
