//! Intake in PostgreSQL (#743, ADR 0024): a source's lease, its checkpoint and the one
//! admission that every batch goes through.
//!
//! `orbit_contracts::intake::testing::ReferenceAdmission` says what "admitted" means;
//! this answers every batch the same way. What the reference gets from one lock comes
//! from one transaction that **locks the source's row first**: a takeover, another
//! reader and a delivery all wait for it or come before it, so a batch is admitted
//! under the lease and the checkpoint it was checked against, or not at all.
//!
//! A record that needs attention opens an *opening* here. It starts nothing: what
//! becomes of an opening is decided between intake and the work ledger (#744).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use async_trait::async_trait;
use orbit_contracts::intake::{
    state_is_known, Admission, Admitted, Batch, BatchRefusal, Checkpoint, Lease, Order, Place,
    Position, Record, RecordRefusal, Rejected, Revision, Scope, SourceDescriptor, Stored,
    Unavailable,
};
use orbit_domain::canonical_checksum;
use serde::Serialize;
use sqlx::types::Json;
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

/// A worker as its token says it is. Without a profile it reads no source.
#[derive(Debug, Clone, Copy)]
pub struct IntakeWorker {
    pub org_id: Uuid,
    pub token_id: Uuid,
    pub profile_id: Option<Uuid>,
}

/// [`Store::intake_for_worker`].
pub struct WorkerIntake<'a> {
    store: &'a Store,
    worker: IntakeWorker,
}

#[derive(sqlx::FromRow)]
struct SourceRow {
    org_id: Uuid,
    descriptor: Json<SourceDescriptor>,
    worker_profile_id: Option<Uuid>,
    lease_token_id: Option<Uuid>,
    generation: i64,
    held: bool,
    paused: bool,
    sequence: i64,
    position: Option<Json<Position>>,
    last_batch: Option<String>,
    snapshot_id: Option<String>,
    snapshot_seq: i64,
}

/// What a batch leaves behind for one key.
struct NewRecord {
    revision: Option<Revision>,
    subject: Option<String>,
    present: bool,
    attention: bool,
    payload: serde_json::Value,
}

fn json_text<T: Serialize>(value: &T) -> StoreResult<String> {
    serde_json::to_string(value).map_err(|error| StoreError::Internal(error.to_string()))
}

fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

/// Nothing is known to be stored. The reader or the sender tries again; the database's
/// own words go to the log, not to them.
fn unavailable(error: StoreError) -> Unavailable {
    tracing::warn!(%error, "intake storage failed");
    Unavailable("storage failed".into())
}

impl Store {
    /// Register a source of an organization, read by the workers of a profile of the same
    /// organization, or by nobody yet. A descriptor that contradicts itself is not a source.
    pub async fn create_intake_source(
        &self,
        org_id: Uuid,
        worker_profile_id: Option<Uuid>,
        descriptor: &SourceDescriptor,
    ) -> StoreResult<Uuid> {
        descriptor
            .validate()
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let id = Uuid::now_v7();
        let created = sqlx::query(
            "INSERT INTO intake_sources (id, org_id, kind, descriptor, worker_profile_id) \
             SELECT $1, $2, $3, $4, $5 \
             WHERE $5::uuid IS NULL \
                OR EXISTS (SELECT 1 FROM worker_profiles WHERE id = $5 AND org_id = $2)",
        )
        .bind(id)
        .bind(org_id)
        .bind(&descriptor.kind)
        .bind(Json(descriptor))
        .bind(worker_profile_id)
        .execute(&self.pool)
        .await?;
        if created.rows_affected() == 0 {
            return Err(StoreError::NotFound("worker setup".into()));
        }
        Ok(id)
    }

    /// Grant the source's lease to a worker: when nobody holds it, when it lapsed, or
    /// when the same worker asks again (it started again and lost its place). Every grant
    /// moves the fence, so whoever held the one before stores nothing any more. `None`:
    /// somebody else holds it. A source that is not this worker's is not found. Returns the
    /// version of the configuration with the lease.
    pub async fn acquire_intake_lease(
        &self,
        worker: &IntakeWorker,
        source: Uuid,
        worker_id: &str,
        lease_seconds: u64,
    ) -> StoreResult<Option<(Lease, u64)>> {
        let granted = sqlx::query_as::<_, (i64, i64)>(
            r#"
            UPDATE intake_sources
            SET generation = generation + 1, holder = $5, lease_token_id = $4,
                lease_until = now() + make_interval(secs => $6), updated_at = now()
            WHERE id = $1 AND org_id = $2 AND worker_profile_id = $3
              AND (holder IS NULL OR lease_until <= now()
                   OR (holder = $5 AND lease_token_id = $4))
            RETURNING generation, version
            "#,
        )
        .bind(source)
        .bind(worker.org_id)
        .bind(worker.profile_id)
        .bind(worker.token_id)
        .bind(worker_id)
        .bind(lease_seconds as f64)
        .fetch_optional(&self.pool)
        .await?;
        if let Some((generation, version)) = granted {
            let lease = Lease {
                tenant: worker.org_id,
                source,
                generation: unsigned(generation),
            };
            return Ok(Some((lease, unsigned(version))));
        }
        let held: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM intake_sources \
             WHERE id = $1 AND org_id = $2 AND worker_profile_id = $3)",
        )
        .bind(source)
        .bind(worker.org_id)
        .bind(worker.profile_id)
        .fetch_one(&self.pool)
        .await?;
        if held {
            Ok(None)
        } else {
            Err(StoreError::NotFound("intake source".into()))
        }
    }

    /// Extend the lease of the worker it was granted to. A lease that lapsed and was
    /// granted to nobody else is still its holder's to renew, and its batches are still
    /// admitted: the fence decides, not the clock. `caught_up`: the reader found nothing
    /// more to read since it renewed last.
    pub async fn renew_intake_lease(
        &self,
        worker: &IntakeWorker,
        source: Uuid,
        generation: u64,
        lease_seconds: u64,
        caught_up: bool,
    ) -> StoreResult<bool> {
        let Ok(generation) = i64::try_from(generation) else {
            return Ok(false);
        };
        let renewed = sqlx::query(
            r#"
            UPDATE intake_sources
            SET lease_until = now() + make_interval(secs => $6), updated_at = now(),
                caught_up_at = CASE WHEN $7 AND paused_at IS NULL THEN now() ELSE caught_up_at END
            WHERE id = $1 AND org_id = $2 AND worker_profile_id = $3
              AND lease_token_id = $4 AND generation = $5 AND holder IS NOT NULL
            "#,
        )
        .bind(source)
        .bind(worker.org_id)
        .bind(worker.profile_id)
        .bind(worker.token_id)
        .bind(generation)
        .bind(lease_seconds as f64)
        .bind(caught_up)
        .execute(&self.pool)
        .await?;
        Ok(renewed.rows_affected() == 1)
    }

    /// Give the lease back. The fence moves, so a batch that its holder still has on
    /// the way is not admitted after the release.
    pub async fn release_intake_lease(
        &self,
        worker: &IntakeWorker,
        source: Uuid,
        generation: u64,
    ) -> StoreResult<bool> {
        let Ok(generation) = i64::try_from(generation) else {
            return Ok(false);
        };
        let released = sqlx::query(
            r#"
            UPDATE intake_sources
            SET generation = generation + 1, holder = NULL, lease_token_id = NULL,
                lease_until = NULL, updated_at = now()
            WHERE id = $1 AND org_id = $2 AND worker_profile_id = $3
              AND lease_token_id = $4 AND generation = $5 AND holder IS NOT NULL
            "#,
        )
        .bind(source)
        .bind(worker.org_id)
        .bind(worker.profile_id)
        .bind(worker.token_id)
        .bind(generation)
        .execute(&self.pool)
        .await?;
        Ok(released.rows_affected() == 1)
    }

    /// Admission for one worker: only for the sources of its profile, and only under a
    /// lease that was granted to its token. Checked under the lock that admits.
    pub fn intake_for_worker(&self, worker: IntakeWorker) -> WorkerIntake<'_> {
        WorkerIntake {
            store: self,
            worker,
        }
    }

    async fn intake_checkpoint(
        &self,
        lease: &Lease,
        worker: Option<&IntakeWorker>,
    ) -> StoreResult<Place> {
        let Ok(generation) = i64::try_from(lease.generation) else {
            return Ok(Place::Lost);
        };
        let row = sqlx::query_as::<_, (i64, Option<Json<Position>>, bool)>(
            "SELECT sequence, position, paused_at IS NOT NULL FROM intake_sources \
             WHERE id = $1 AND org_id = $2 AND generation = $3 AND holder IS NOT NULL \
               AND (NOT $4 OR (org_id = $5 AND worker_profile_id = $6 AND lease_token_id = $7))",
        )
        .bind(lease.source)
        .bind(lease.tenant)
        .bind(generation)
        .bind(worker.is_some())
        .bind(worker.map(|worker| worker.org_id))
        .bind(worker.and_then(|worker| worker.profile_id))
        .bind(worker.map(|worker| worker.token_id))
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some((_, _, true)) => Place::Paused,
            Some((sequence, position, false)) => Place::held(Checkpoint {
                sequence: unsigned(sequence),
                position: position.map(|position| position.0),
            }),
            None => Place::Lost,
        })
    }

    /// One batch, in one transaction. Every return before the commit leaves nothing.
    async fn admit_intake(
        &self,
        batch: Batch,
        worker: Option<&IntakeWorker>,
    ) -> StoreResult<Admitted> {
        let mut tx = self.pool.begin().await?;
        // The lock comes first and everything else is read after it.
        let Some(source) = sqlx::query_as::<_, SourceRow>(
            "SELECT org_id, descriptor, worker_profile_id, lease_token_id, generation, holder IS NOT NULL AS held, \
                    paused_at IS NOT NULL AS paused, sequence, \
                    position, last_batch, \
                    snapshot_id, snapshot_seq \
             FROM intake_sources WHERE id = $1 FOR UPDATE",
        )
        .bind(batch.source)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(Admitted::Refused(BatchRefusal::UnknownSource));
        };
        if let Some(worker) = worker {
            // Another organization's source, and one that this worker's profile does not
            // read, look to it like one that does not exist.
            if worker.org_id != source.org_id
                || worker.profile_id.is_none()
                || worker.profile_id != source.worker_profile_id
            {
                return Ok(Admitted::Refused(BatchRefusal::UnknownSource));
            }
            // A delivery needs no lease, so nothing would order it or tie it to a reader.
            if matches!(batch.order, Order::Delivery { .. }) {
                return Ok(Admitted::Refused(BatchRefusal::NotDeclared {
                    rule: "a worker hands over what it read and no deliveries".into(),
                }));
            }
        }
        let descriptor = source.descriptor.0;
        if let Some(refusal) = batch.refusal(source.org_id, &descriptor) {
            return Ok(Admitted::Refused(refusal));
        }
        let digest = canonical_checksum(&batch);
        let latest = unsigned(source.sequence);
        match &batch.order {
            Order::Reader { generation, after } => {
                // A generation that nobody holds (never granted, or given back) is
                // nobody's to write under.
                let granted = worker.is_none_or(|w| source.lease_token_id == Some(w.token_id));
                if !source.held || !granted || *generation != unsigned(source.generation) {
                    return Ok(Admitted::Fenced {
                        generation: unsigned(source.generation),
                    });
                }
                if *after != latest {
                    let repeated = after.checked_add(1) == Some(latest)
                        && source.last_batch.as_deref() == Some(digest.as_str());
                    return Ok(if repeated {
                        Admitted::Duplicate
                    } else {
                        Admitted::Behind {
                            sequence: latest,
                            position: source.position.map(|position| position.0),
                        }
                    });
                }
            }
            Order::Delivery { id } => {
                let new = sqlx::query(
                    "INSERT INTO intake_deliveries (source_id, delivery_id) VALUES ($1, $2) \
                     ON CONFLICT DO NOTHING",
                )
                .bind(batch.source)
                .bind(id)
                .execute(&mut *tx)
                .await?;
                if new.rows_affected() == 0 {
                    return Ok(Admitted::Duplicate);
                }
            }
        }
        // Last: what was stored before is safe, also while the source is paused.
        if source.paused {
            return Ok(Admitted::Paused);
        }
        let (sequence, delivery) = match &batch.order {
            Order::Reader { .. } => (Some(source.sequence + 1), None),
            Order::Delivery { id } => (None, Some(id.clone())),
        };

        if descriptor.kind == "kubernetes.deployment.v1"
            && !crate::deployment_duties::accepts(&mut tx, &batch).await?
        {
            return Ok(Admitted::Refused(BatchRefusal::Malformed(
                "inactive duty, stale sample or wrong Deployment".into(),
            )));
        }
        let mut stored = Stored::default();
        let mut named: BTreeSet<String> = BTreeSet::new();
        let mut accepted = Vec::with_capacity(batch.records.len());
        let mut rejected_keys = Vec::new();
        let refusals = batch.record_refusals(&descriptor);
        for (index, (record, refusal)) in batch.records.into_iter().zip(refusals).enumerate() {
            // A thing that was named exists, also when its record cannot be stored.
            let key = (refusal != Some(RecordRefusal::InvalidKey)).then(|| record.key().to_owned());
            named.extend(key.clone());
            match refusal {
                Some(refusal) => {
                    stored.rejected.push(Rejected { index, refusal });
                    rejected_keys.push(key);
                }
                None => accepted.push(record),
            }
        }

        // What is stored for the keys of this batch, read once. The records are then
        // taken in their order: two of one key may come in one batch.
        let keys: Vec<&str> = accepted.iter().map(Record::key).collect();
        let mut known: HashMap<String, (Option<Revision>, bool)> =
            sqlx::query_as::<_, (String, Option<Json<Revision>>, bool)>(
                "SELECT key, revision, present FROM intake_records \
                 WHERE source_id = $1 AND key = ANY($2)",
            )
            .bind(batch.source)
            .bind(&keys)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|(key, revision, present)| (key, (revision.map(|r| r.0), present)))
            .collect();
        let mut open: BTreeSet<String> = sqlx::query_scalar::<_, String>(
            "SELECT key FROM intake_openings \
             WHERE source_id = $1 AND closed_at IS NULL AND key = ANY($2)",
        )
        .bind(batch.source)
        .bind(&keys)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();

        let mut write: BTreeMap<String, NewRecord> = BTreeMap::new();
        let mut opened: Vec<String> = Vec::new();
        for record in accepted {
            let (key, new) = match record {
                Record::Event {
                    key,
                    subject,
                    attention,
                    payload,
                } => (
                    key,
                    NewRecord {
                        revision: None,
                        subject,
                        present: true,
                        attention,
                        payload,
                    },
                ),
                Record::State {
                    key,
                    revision,
                    present,
                    attention,
                    payload,
                } => (
                    key,
                    NewRecord {
                        revision: Some(revision),
                        subject: None,
                        present,
                        attention,
                        payload,
                    },
                ),
            };
            let nothing_new = match (known.get(&key), &new.revision) {
                (None, _) => false,
                (Some((Some(have), was)), Some(revision)) => {
                    state_is_known((have, *was), (revision, new.present))
                }
                // An event is stored once and never replaced.
                (Some(_), _) => true,
            };
            if nothing_new {
                stored.unchanged += 1;
                continue;
            }
            stored.changed += 1;
            if new.attention && new.present && open.insert(key.clone()) {
                stored.work_opened += 1;
                opened.push(key.clone());
            }
            known.insert(key.clone(), (new.revision.clone(), new.present));
            write.insert(key, new);
        }

        if !write.is_empty() {
            let mut columns = (vec![], vec![], vec![], vec![], vec![], vec![]);
            for (key, new) in &write {
                columns.0.push(key.as_str());
                columns
                    .1
                    .push(new.revision.as_ref().map(json_text).transpose()?);
                columns
                    .2
                    .push(new.subject.as_ref().map(json_text).transpose()?);
                columns.3.push(new.present);
                columns.4.push(new.attention);
                columns.5.push(json_text(&new.payload)?);
            }
            sqlx::query(
                r#"
                INSERT INTO intake_records
                    (source_id, key, revision, subject, present, attention, payload)
                SELECT $1, n.key, n.revision::json, n.subject::json, n.present, n.attention,
                       n.payload::json
                FROM unnest($2::text[], $3::text[], $4::text[], $5::bool[], $6::bool[], $7::text[])
                    AS n(key, revision, subject, present, attention, payload)
                ON CONFLICT (source_id, key) DO UPDATE
                SET revision = EXCLUDED.revision, subject = EXCLUDED.subject,
                    present = EXCLUDED.present, attention = EXCLUDED.attention,
                    payload = EXCLUDED.payload, changed_at = now()
                "#,
            )
            .bind(batch.source)
            .bind(columns.0)
            .bind(columns.1)
            .bind(columns.2)
            .bind(columns.3)
            .bind(columns.4)
            .bind(columns.5)
            .execute(&mut *tx)
            .await?;
        }
        if !opened.is_empty() {
            sqlx::query(
                r#"
                INSERT INTO intake_openings (source_id, key, occurrence)
                SELECT $1, n.key, 1 + COALESCE(
                    (SELECT max(o.occurrence) FROM intake_openings o
                     WHERE o.source_id = $1 AND o.key = n.key), 0)
                FROM unnest($2::text[]) AS n(key)
                "#,
            )
            .bind(batch.source)
            .bind(&opened)
            .execute(&mut *tx)
            .await?;
        }
        if matches!(
            descriptor.kind.as_str(),
            "kubernetes.watch" | "kubernetes.deployment.v1"
        ) && sequence.is_some()
            && !open.is_empty()
        {
            // Include existing openings so a new replica can catch up after a
            // previous build admitted the first warning during a rolling upgrade.
            sqlx::query(
                "WITH inserted AS (
                    INSERT INTO incidents(org_id, source_id, key, occurrence)
                    SELECT $1, source_id, key, occurrence FROM intake_openings
                    WHERE source_id = $2 AND key = ANY($3) AND closed_at IS NULL
                    ON CONFLICT (source_id, key, occurrence) DO NOTHING RETURNING id, occurrence
                )
                INSERT INTO incident_transitions(incident_id, version, observed_sequence, phase, severity)
                SELECT id, 1, $4, CASE WHEN occurrence = 1 THEN 'open' ELSE 'reopened' END, 'warning'
                FROM inserted",
            )
            .bind(source.org_id)
            .bind(batch.source)
            .bind(open.into_iter().collect::<Vec<_>>())
            .bind(sequence)
            .execute(&mut *tx)
            .await?;
            if descriptor.kind == "kubernetes.deployment.v1" && !opened.is_empty() {
                crate::deployment_duties::enqueue(&mut tx, batch.source).await?;
            }
        }
        if !stored.rejected.is_empty() {
            let places: Vec<i32> = stored
                .rejected
                .iter()
                .map(|r| i32::try_from(r.index).unwrap_or(i32::MAX))
                .collect();
            let refusals = stored
                .rejected
                .iter()
                .map(|r| match serde_json::to_value(r.refusal) {
                    Ok(serde_json::Value::String(name)) => Ok(name),
                    other => Err(StoreError::Internal(format!("not a name: {other:?}"))),
                })
                .collect::<StoreResult<Vec<String>>>()?;
            sqlx::query(
                r#"
                INSERT INTO intake_rejections
                    (source_id, sequence, delivery_id, position_in_batch, refusal, key)
                SELECT $1, $2, $3, n.place, n.refusal, n.key
                FROM unnest($4::int[], $5::text[], $6::text[]) AS n(place, refusal, key)
                ORDER BY n.place
                "#,
            )
            .bind(batch.source)
            .bind(sequence)
            .bind(&delivery)
            .bind(places)
            .bind(refusals)
            .bind(rejected_keys)
            .execute(&mut *tx)
            .await?;
        }

        // A picture is drawn in parts. What any part names, and what anything else
        // reports meanwhile, is marked; the last part removes what has no mark.
        let (mut snapshot_id, mut snapshot_seq) = (source.snapshot_id, source.snapshot_seq);
        // A relist after a gap may reuse the interrupted list's ID.
        if batch.gap.is_some() {
            snapshot_id = None;
        }
        let mut finished = false;
        if let Scope::Snapshot { id, last } = batch.scope {
            if snapshot_id.as_deref() != Some(id.as_str()) {
                snapshot_seq += 1;
                snapshot_id = Some(id);
            }
            finished = last;
        }
        if snapshot_id.is_some() && !named.is_empty() {
            let named: Vec<String> = named.into_iter().collect();
            sqlx::query(
                "UPDATE intake_records SET snapshot_seq = $3 \
                 WHERE source_id = $1 AND key = ANY($2)",
            )
            .bind(batch.source)
            .bind(named)
            .bind(snapshot_seq)
            .execute(&mut *tx)
            .await?;
        }
        if finished {
            let gone = sqlx::query(
                "UPDATE intake_records SET present = false, changed_at = now() \
                 WHERE source_id = $1 AND present AND snapshot_seq IS DISTINCT FROM $2",
            )
            .bind(batch.source)
            .bind(snapshot_seq)
            .execute(&mut *tx)
            .await?;
            stored.gone = usize::try_from(gone.rows_affected()).unwrap_or(usize::MAX);
            snapshot_id = None;
        }

        // A gap forgets the position that could not be resumed from.
        let moves = batch.checkpoint.is_some() || batch.gap.is_some();
        if let Some(gap) = &batch.gap {
            sqlx::query(
                "INSERT INTO intake_gaps (source_id, sequence, gap) VALUES ($1, $2, $3::json)",
            )
            .bind(batch.source)
            .bind(source.sequence + 1)
            .bind(json_text(gap)?)
            .execute(&mut *tx)
            .await?;
        }
        let position = batch.checkpoint.as_ref().map(json_text).transpose()?;
        sqlx::query(
            r#"
            UPDATE intake_sources
            SET sequence = COALESCE($2, sequence),
                last_batch = CASE WHEN $2::bigint IS NULL THEN last_batch ELSE $3 END,
                position = CASE WHEN $4 THEN $5::json ELSE position END,
                snapshot_id = $6, snapshot_seq = $7, updated_at = now(),
                last_admitted_at = clock_timestamp()
            WHERE id = $1
            "#,
        )
        .bind(batch.source)
        .bind(sequence)
        .bind(digest)
        .bind(moves)
        .bind(position)
        .bind(snapshot_id)
        .bind(snapshot_seq)
        .execute(&mut *tx)
        .await?;
        stored.sequence = sequence.map(unsigned);
        tx.commit().await?;
        Ok(Admitted::Stored(stored))
    }
}

#[async_trait]
impl Admission for WorkerIntake<'_> {
    async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable> {
        self.store
            .intake_checkpoint(lease, Some(&self.worker))
            .await
            .map_err(unavailable)
    }

    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        self.store
            .admit_intake(batch, Some(&self.worker))
            .await
            .map_err(unavailable)
    }
}

/// For the platform's own callers, which checked who asks: a receiver of deliveries. A
/// worker goes through [`Store::intake_for_worker`].
#[async_trait]
impl Admission for Store {
    async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable> {
        self.intake_checkpoint(lease, None)
            .await
            .map_err(unavailable)
    }

    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        self.admit_intake(batch, None).await.map_err(unavailable)
    }
}
