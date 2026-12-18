//! The execution plane's side of intake (#743, ADR 0024): a source's lease and admission
//! over the worker API.
//!
//! Nothing in this release reads a source, so only the tests use this. #745 is the first
//! reader.
#![cfg_attr(not(test), allow(dead_code))]

use async_trait::async_trait;
use orbit_contracts::intake::{
    Admission, Admitted, Batch, BatchRefusal, Lease, LeaseGrant, LeaseRef, LeaseRenewal,
    LeaseRequest, LeaseStatus, Place, Unavailable, MAX_REQUEST_BYTES,
};
use uuid::Uuid;

use crate::client::WorkerClient;

/// Why a lease was not granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotGranted {
    /// Another reader holds the source. Ask again later.
    Held,
    /// The API did not answer, or not with a grant. Nothing is known about the source.
    Unavailable(String),
}

/// Admission through the worker API.
///
/// Only an answer that this build can read counts as one. Everything else is
/// [`Unavailable`]: an error status, a timeout, an answer of a later release, and the 404
/// of an API replica that does not have these routes yet. Then nothing is acknowledged
/// and the reader tries again, perhaps at another replica.
#[derive(Clone)]
pub struct WorkerIntake {
    client: WorkerClient,
    worker_id: String,
}

fn unavailable(error: anyhow::Error) -> Unavailable {
    Unavailable(format!("{error:#}"))
}

impl WorkerIntake {
    pub fn new(client: WorkerClient, worker_id: impl Into<String>) -> Self {
        Self {
            client,
            worker_id: worker_id.into(),
        }
    }

    pub async fn acquire(&self, source: Uuid) -> Result<Lease, NotGranted> {
        let request = LeaseRequest {
            worker_id: self.worker_id.clone(),
        };
        let path = format!("/api/v1/worker/intake/sources/{source}/lease");
        let grant: LeaseGrant = self
            .client
            .post_json(&path, &request)
            .await
            .map_err(|error| match WorkerClient::status_of(&error) {
                Some(409) => NotGranted::Held,
                _ => NotGranted::Unavailable(format!("{error:#}")),
            })?;
        Ok(Lease {
            tenant: grant.tenant,
            source,
            generation: grant.generation,
        })
    }

    /// Whether the lease still stands. `caught_up`: a read succeeded since the last
    /// renewal and found nothing more to read.
    pub async fn renew(&self, lease: &Lease, caught_up: bool) -> Result<bool, Unavailable> {
        let path = format!("/api/v1/worker/intake/sources/{}/renew", lease.source);
        let request = LeaseRenewal {
            generation: lease.generation,
            caught_up,
        };
        let status: LeaseStatus = self
            .client
            .post_json(&path, &request)
            .await
            .map_err(unavailable)?;
        Ok(status.held)
    }

    pub async fn release(&self, lease: &Lease) -> Result<(), Unavailable> {
        let path = format!("/api/v1/worker/intake/sources/{}/release", lease.source);
        let request = LeaseRef {
            generation: lease.generation,
        };
        self.client
            .post_empty(&path, &request)
            .await
            .map_err(unavailable)
    }
}

#[async_trait]
impl Admission for WorkerIntake {
    async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable> {
        let path = format!(
            "/api/v1/worker/intake/sources/{}/checkpoint?generation={}",
            lease.source, lease.generation
        );
        self.client.get_json(&path).await.map_err(unavailable)
    }

    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        let body = serde_json::to_vec(&batch.for_transport())
            .map_err(|error| Unavailable(error.to_string()))?;
        if body.len() > MAX_REQUEST_BYTES {
            // Only payloads that each fit and together do not can be this large: the
            // answer admission would give.
            return Ok(Admitted::Refused(BatchRefusal::TooLarge));
        }
        self.client
            .post_verbatim("/api/v1/worker/intake/batches", body)
            .await
            .map_err(unavailable)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use orbit_contracts::intake::testing::{
        assert_answers_like_the_reference, assert_source_contract_with, shapes, AdmissionUnderTest,
        FakeIssues, FakeLog, FakeQueue, FakeResources, Picture, StateRow,
    };
    use orbit_contracts::intake::{
        Checkpoint, Gap, Order, Position, Record, RecordRefusal, Rejected, Revision, Scope,
        SourceDescriptor, INTAKE_CONTRACT_VERSION, MAX_KEY_CHARS, MAX_RECORD_BYTES,
    };
    use orbit_domain::UserRole;
    use orbit_store::intake_control::{IntakeChange, IntakeOperator};
    use orbit_store::Store;
    use serde_json::{json, Value};
    use sqlx::types::Json;

    use super::*;

    /// Two API replicas on one database, and for each organization a worker token of the
    /// profile that reads its sources. Calls go to the replicas in turn.
    struct Replicas {
        store: Store,
        urls: [String; 2],
        shutdown: tokio_util::sync::CancellationToken,
        calls: AtomicUsize,
        /// By organization: the profile and its token.
        readers: Mutex<HashMap<Uuid, (Uuid, String)>>,
        sources: Mutex<HashMap<Uuid, Uuid>>,
        /// Sources that another profile reads by now, and its token.
        moved: Mutex<HashMap<Uuid, String>>,
    }

    impl Drop for Replicas {
        fn drop(&mut self) {
            self.shutdown.cancel();
        }
    }

    impl Replicas {
        /// `None` without `ORBIT_TEST_DATABASE_URL`: the test is skipped. CI sets it.
        async fn start() -> Option<Self> {
            let url = orbit_store::test_database_url()?;
            let store = Store::connect(&url, 8).await.expect("connect");
            store.migrate().await.expect("migrate");
            let org = store
                .create_organization(
                    &format!("intake-api-{}", Uuid::now_v7()),
                    "Intake",
                    orbit_domain::OrganizationMode::Personal,
                )
                .await
                .unwrap();
            let user = store
                .ensure_user(org.id, "intake@test.local", "Intake", UserRole::Owner)
                .await
                .unwrap();
            let shutdown = tokio_util::sync::CancellationToken::new();
            let second = Store::connect(&url, 8).await.expect("connect");
            let urls = [
                crate::test_api::serve(store.clone(), &org, &user, shutdown.clone()).await,
                crate::test_api::serve(second, &org, &user, shutdown.clone()).await,
            ];
            Some(Self {
                store,
                urls,
                shutdown,
                calls: AtomicUsize::new(0),
                readers: Mutex::default(),
                sources: Mutex::default(),
                moved: Mutex::default(),
            })
        }

        async fn token(&self, org: Uuid, profile: Option<Uuid>) -> String {
            let issued = orbit_security::issue_worker_token();
            self.store
                .create_worker_token(org, profile, "reader", &issued.prefix, &issued.hash, &[])
                .await
                .unwrap();
            issued.token
        }

        async fn profile(&self, org: Uuid) -> Uuid {
            sqlx::query_scalar(
                "INSERT INTO worker_profiles (id, org_id, name, harness_kind) \
                 VALUES ($1, $2, $3, 'mock') RETURNING id",
            )
            .bind(Uuid::now_v7())
            .bind(org)
            .bind(format!("readers-{}", Uuid::now_v7()))
            .fetch_one(self.store.pool())
            .await
            .unwrap()
        }

        fn at(&self, replica: usize, token: &str, worker_id: &str) -> WorkerIntake {
            let client = WorkerClient::new(&self.urls[replica % 2], token).unwrap();
            WorkerIntake::new(client, worker_id)
        }

        /// The source's reader, at the next replica.
        fn reader(&self, source: Uuid, worker_id: &str) -> WorkerIntake {
            let replica = self.calls.fetch_add(1, Ordering::Relaxed);
            if let Some(token) = self.moved.lock().unwrap().get(&source) {
                return self.at(replica, token, worker_id);
            }
            let readers = self.readers.lock().unwrap();
            let org = self.sources.lock().unwrap().get(&source).copied();
            // A source nobody registered: any reader may ask for it.
            let (_, token) = org
                .and_then(|org| readers.get(&org))
                .or_else(|| readers.values().next())
                .expect("a reader");
            self.at(replica, token, worker_id)
        }

        async fn lapse(&self, source: Uuid) {
            sqlx::query(
                "UPDATE intake_sources SET lease_until = now() - interval '1 second' \
                 WHERE id = $1 AND holder IS NOT NULL",
            )
            .bind(source)
            .execute(self.store.pool())
            .await
            .unwrap();
        }
    }

    #[async_trait]
    impl Admission for Replicas {
        async fn checkpoint(&self, lease: &Lease) -> Result<Place, Unavailable> {
            self.reader(lease.source, "reader").checkpoint(lease).await
        }
        async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
            if matches!(batch.order, Order::Delivery { .. }) {
                // Received by the platform itself, never from a worker.
                return self.store.admit(batch).await;
            }
            self.reader(batch.source, "reader").admit(batch).await
        }
    }

    #[async_trait]
    impl AdmissionUnderTest for Replicas {
        async fn tenant(&self) -> Uuid {
            let org = self
                .store
                .create_organization(
                    &format!("intake-tenant-{}", Uuid::now_v7()),
                    "Intake",
                    orbit_domain::OrganizationMode::Personal,
                )
                .await
                .unwrap()
                .id;
            let profile = self.profile(org).await;
            let token = self.token(org, Some(profile)).await;
            self.readers.lock().unwrap().insert(org, (profile, token));
            org
        }

        async fn add_source(&self, tenant: Uuid, descriptor: &SourceDescriptor) -> Uuid {
            let profile = self.readers.lock().unwrap()[&tenant].0;
            let source = self
                .store
                .create_intake_source(tenant, Some(profile), descriptor)
                .await
                .unwrap();
            self.sources.lock().unwrap().insert(source, tenant);
            source
        }

        async fn take_lease(&self, source: Uuid) -> Lease {
            self.lapse(source).await;
            self.reader(source, &format!("reader-{}", Uuid::now_v7()))
                .acquire(source)
                .await
                .unwrap()
        }

        async fn close_work(&self, source: Uuid, key: &str) -> bool {
            sqlx::query(
                "UPDATE intake_openings SET closed_at = now() \
                 WHERE source_id = $1 AND key = $2 AND closed_at IS NULL",
            )
            .bind(source)
            .bind(key)
            .execute(self.store.pool())
            .await
            .unwrap()
            .rows_affected()
                == 1
        }

        async fn pause(&self, source: Uuid, paused: bool) {
            let org = self.sources.lock().unwrap()[&source];
            let by = IntakeOperator {
                reason: "the suite".into(),
                ..Default::default()
            };
            self.store
                .pause_intake_source(org, source, paused, &by)
                .await
                .unwrap();
        }

        async fn reconfigure(&self, source: Uuid, start_over: Option<&str>) {
            let org = self.sources.lock().unwrap()[&source];
            let version = self.store.intake_status(org, source).await.unwrap().version;
            let profile = self.profile(org).await;
            let token = self.token(org, Some(profile)).await;
            let change = IntakeChange {
                worker_profile_id: Some(Some(profile)),
                start_over: start_over.is_some(),
                ..Default::default()
            };
            let by = IntakeOperator {
                reason: start_over.unwrap_or("other readers").into(),
                ..Default::default()
            };
            self.store
                .change_intake_source(org, source, version, &change, &by)
                .await
                .unwrap();
            self.moved.lock().unwrap().insert(source, token);
        }

        async fn picture(&self, source: Uuid) -> Picture {
            let pool = self.store.pool();
            let mut picture = Picture::default();
            type Row = (String, Option<Json<Revision>>, bool, bool, Json<Value>);
            let records = sqlx::query_as::<_, Row>(
                "SELECT key, revision, present, attention, payload FROM intake_records \
                 WHERE source_id = $1",
            );
            for (key, revision, present, attention, Json(payload)) in
                records.bind(source).fetch_all(pool).await.unwrap()
            {
                match revision {
                    Some(Json(revision)) => {
                        let row = StateRow {
                            revision,
                            present,
                            attention,
                            payload,
                        };
                        picture.states.insert(key, row);
                    }
                    None => {
                        picture.events.insert(key, payload);
                    }
                }
            }
            let openings = sqlx::query_as::<_, (String, bool)>(
                "SELECT key, closed_at IS NULL FROM intake_openings WHERE source_id = $1",
            );
            for (key, open) in openings.bind(source).fetch_all(pool).await.unwrap() {
                picture.work_opened += 1;
                if open {
                    picture.open_work.insert(key);
                }
            }
            let gaps = sqlx::query_scalar::<_, Json<Gap>>(
                "SELECT gap FROM intake_gaps WHERE source_id = $1 ORDER BY id",
            );
            let gaps = gaps.bind(source).fetch_all(pool).await.unwrap();
            picture.gaps = gaps.into_iter().map(|gap| gap.0).collect();
            let refusals = sqlx::query_scalar::<_, String>(
                "SELECT refusal FROM intake_rejections WHERE source_id = $1 ORDER BY id",
            );
            let refusals = refusals.bind(source).fetch_all(pool).await.unwrap();
            picture.rejected = refusals
                .into_iter()
                .map(|name| serde_json::from_value::<RecordRefusal>(json!(name)).unwrap())
                .collect();
            let (sequence, position) = sqlx::query_as::<_, (i64, Option<Json<Position>>)>(
                "SELECT sequence, position FROM intake_sources WHERE id = $1",
            )
            .bind(source)
            .fetch_one(pool)
            .await
            .unwrap();
            picture.checkpoint = Checkpoint {
                sequence: sequence as u64,
                position: position.map(|position| position.0),
            };
            picture
        }
    }

    fn event(key: &str, payload: Value) -> Record {
        Record::Event {
            key: key.into(),
            subject: None,
            attention: true,
            payload,
        }
    }

    fn batch(lease: &Lease, after: u64, records: Vec<Record>) -> Batch {
        Batch {
            contract: INTAKE_CONTRACT_VERSION,
            tenant: lease.tenant,
            source: lease.source,
            order: Order::Reader {
                generation: lease.generation,
                after,
            },
            scope: Scope::Changes,
            checkpoint: Some(Position(format!("at\u{0}{after}"))),
            gap: None,
            records,
            omitted: vec![],
        }
    }

    /// The suite of the contract, with every call over HTTP and the replicas in turn.
    #[tokio::test]
    async fn every_fake_reader_passes_the_suite_over_the_worker_api() {
        let Some(api) = Replicas::start().await else {
            return;
        };
        assert_source_contract_with(&api, || FakeLog::with(60), 7).await;
        assert_source_contract_with(&api, || FakeQueue::with(60), 7).await;
        assert_source_contract_with(&api, || FakeResources::with(40), 7).await;
        assert_source_contract_with(&api, || FakeIssues::with(40), 7).await;
    }

    #[tokio::test]
    async fn the_worker_api_answers_every_batch_as_the_reference_does() {
        let Some(api) = Replicas::start().await else {
            return;
        };
        assert_answers_like_the_reference(&api).await;
    }

    /// A batch the contract allows arrives, also when it is larger than the
    /// installation's limit for a request, and a record that is far too large is rejected
    /// alone. Other routes keep their limit.
    #[tokio::test]
    async fn no_allowed_batch_is_too_large_to_arrive() {
        let Some(api) = Replicas::start().await else {
            return;
        };
        let tenant = api.tenant().await;
        let source = api.add_source(tenant, &shapes::kafka()).await;
        let lease = api.take_lease(source).await;
        // Sixteen payloads at the limit of a record: the limit of a batch, less a bit.
        let full = "x".repeat(MAX_RECORD_BYTES - 2);
        let mut records: Vec<Record> = (0..15)
            .map(|n| event(&format!("full-{n}"), json!(full)))
            .collect();
        for n in 0..900 {
            let mut key = format!("{n}-");
            key.extend(std::iter::repeat_n(
                '𝛺',
                MAX_KEY_CHARS - key.chars().count(),
            ));
            records.push(event(&key, Value::Null));
        }
        let large = batch(&lease, 0, records);
        assert!(serde_json::to_vec(&large).unwrap().len() > 5 * 1024 * 1024);
        let Admitted::Stored(stored) = api.admit(large).await.unwrap() else {
            panic!("not stored");
        };
        assert_eq!((stored.changed, stored.rejected.len()), (915, 0));

        let huge = json!("x".repeat(20 * 1024 * 1024));
        let records = vec![event("huge", huge), event("after", json!("a\u{0}b"))];
        let Admitted::Stored(stored) = api.admit(batch(&lease, 1, records)).await.unwrap() else {
            panic!("not stored");
        };
        let refused = Rejected {
            index: 0,
            refusal: RecordRefusal::PayloadTooLarge,
        };
        assert_eq!((stored.changed, stored.rejected), (1, vec![refused]));
        // The position and the payload are stored with their NUL.
        let picture = api.picture(source).await;
        assert_eq!(picture.events["after"], json!("a\u{0}b"));
        assert_eq!(
            picture.checkpoint.position,
            Some(Position("at\u{0}1".into()))
        );

        let token = api.readers.lock().unwrap()[&tenant].1.clone();
        let path = format!(
            "{}/api/v1/worker/intake/sources/{source}/renew",
            api.urls[0]
        );
        let refused = reqwest::Client::new()
            .post(path)
            .bearer_auth(token)
            .json(&json!({ "generation": 1, "more": "x".repeat(3 * 1024 * 1024) }))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status().as_u16(), 413);
        // Before it is read: the limit that is named is the installation's.
        let refused: Value = refused.json().await.unwrap();
        assert_eq!(
            refused["error"]["message"],
            "request body must be at most 2097152 bytes"
        );
    }

    /// Two replicas are handed a batch for the same place at the same moment.
    #[tokio::test]
    async fn two_replicas_store_one_batch_for_one_place() {
        let Some(api) = Replicas::start().await else {
            return;
        };
        let tenant = api.tenant().await;
        let token = api.readers.lock().unwrap()[&tenant].1.clone();
        let (one, two) = (api.at(0, &token, "a"), api.at(1, &token, "a"));
        for round in 0..20 {
            let source = api.add_source(tenant, &shapes::kafka()).await;
            let lease = one.acquire(source).await.unwrap();
            let first = batch(&lease, 0, vec![event("a", Value::Null)]);
            // Another batch, or the same one whose answer was slow.
            let second = if round % 2 == 0 {
                batch(&lease, 0, vec![event("b", Value::Null)])
            } else {
                first.clone()
            };
            let (a, b) = tokio::join!(one.admit(first), two.admit(second));
            let (a, b) = (a.unwrap(), b.unwrap());
            let stored = |answer: &Admitted| matches!(answer, Admitted::Stored(_));
            assert!(stored(&a) != stored(&b), "{a:?} {b:?}");
            let late = if stored(&a) { b } else { a };
            if round % 2 == 0 {
                assert!(matches!(late, Admitted::Behind { sequence: 1, .. }));
            } else {
                assert_eq!(late, Admitted::Duplicate);
            }
            assert_eq!(api.picture(source).await.work_opened, 1);
        }
    }

    /// A lease over HTTP: one holder, whoever asks at whichever replica, and nothing for
    /// a token that is not of the source's profile.
    #[tokio::test]
    async fn a_source_is_held_by_one_worker_of_its_profile() {
        let Some(api) = Replicas::start().await else {
            return;
        };
        let tenant = api.tenant().await;
        let source = api.add_source(tenant, &shapes::kafka()).await;
        let (profile, token) = api.readers.lock().unwrap()[&tenant].clone();
        let one = api.at(0, &token, "one");
        let lease = one.acquire(source).await.unwrap();
        assert_eq!(
            api.at(1, &token, "two").acquire(source).await,
            Err(NotGranted::Held)
        );
        // The same name with another token is another worker.
        let second_token = api.token(tenant, Some(profile)).await;
        let namesake = api.at(1, &second_token, "one");
        assert_eq!(namesake.acquire(source).await, Err(NotGranted::Held));
        let records = || vec![event("a", Value::Null)];
        assert!(matches!(
            namesake.admit(batch(&lease, 0, records())).await.unwrap(),
            Admitted::Fenced { .. }
        ));
        assert!(!namesake.renew(&lease, false).await.unwrap());
        namesake.release(&lease).await.unwrap();
        assert!(
            one.renew(&lease, false).await.unwrap(),
            "it was released by another"
        );

        let elsewhere = api.tenant().await;
        let foreign = api.readers.lock().unwrap()[&elsewhere].1.clone();
        let other_profile = api.profile(tenant).await;
        for token in [
            api.token(tenant, None).await,
            api.token(tenant, Some(other_profile)).await,
            foreign,
        ] {
            let stranger = api.at(0, &token, "one");
            let refused = stranger.acquire(source).await;
            assert!(matches!(refused, Err(NotGranted::Unavailable(_))));
            assert_eq!(stranger.checkpoint(&lease).await.unwrap(), Place::Lost);
            assert!(!stranger.renew(&lease, false).await.unwrap());
            assert_eq!(
                stranger.admit(batch(&lease, 0, records())).await.unwrap(),
                Admitted::Refused(BatchRefusal::UnknownSource)
            );
        }
        // Not a worker at all.
        let nobody = api.at(0, "orbit_wk_none", "one");
        assert!(nobody.admit(batch(&lease, 0, records())).await.is_err());

        // A worker hands over no deliveries, also not for a source that receives them.
        let pushed = api.add_source(tenant, &shapes::webhook()).await;
        let delivery = Batch {
            order: Order::Delivery { id: "d-1".into() },
            source: pushed,
            checkpoint: None,
            ..batch(&lease, 0, records())
        };
        assert!(matches!(
            one.admit(delivery).await.unwrap(),
            Admitted::Refused(BatchRefusal::NotDeclared { .. })
        ));
        assert_eq!(api.picture(pushed).await, Picture::default());
        assert_eq!(api.picture(source).await, Picture::default());

        // A disabled profile reads nothing, and its batches are not lost: they are tried
        // again.
        let enabled = |enabled: bool| {
            sqlx::query("UPDATE worker_profiles SET enabled = $2 WHERE id = $1")
                .bind(profile)
                .bind(enabled)
                .execute(api.store.pool())
        };
        enabled(false).await.unwrap();
        assert!(one.admit(batch(&lease, 0, records())).await.is_err());
        assert!(one.checkpoint(&lease).await.is_err());
        enabled(true).await.unwrap();
        assert!(one
            .admit(batch(&lease, 0, records()))
            .await
            .unwrap()
            .durable());

        // Given back, and somebody else goes on from there.
        one.release(&lease).await.unwrap();
        let next = api.at(1, &second_token, "two");
        let after = next.acquire(source).await.unwrap();
        let place = next.checkpoint(&after).await.unwrap().checkpoint().unwrap();
        assert_eq!(place.sequence, 1);
        assert_eq!(one.checkpoint(&lease).await.unwrap(), Place::Lost);
    }

    /// Storage fails inside the transaction: the worker is told to try again and not what
    /// the database said, and the same batch is stored afterwards.
    #[tokio::test]
    async fn a_storage_failure_is_tried_again() {
        let Some(api) = Replicas::start().await else {
            return;
        };
        let tenant = api.tenant().await;
        let source = api.add_source(tenant, &shapes::kafka()).await;
        let lease = api.take_lease(source).await;
        let name = format!("intake_api_fail_{}", source.simple());
        let run = |sql: String| async {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(api.store.pool())
                .await
                .unwrap();
        };
        run(format!(
            "CREATE FUNCTION {name}() RETURNS trigger AS $$ BEGIN \
               IF NEW.id = '{source}' AND NEW.sequence > OLD.sequence THEN \
                 RAISE EXCEPTION 'the disk is full'; END IF; \
               RETURN NEW; END; $$ LANGUAGE plpgsql; \
             CREATE TRIGGER {name} BEFORE UPDATE ON intake_sources \
               FOR EACH ROW EXECUTE FUNCTION {name}();"
        ))
        .await;
        let one = batch(&lease, 0, vec![event("a", Value::Null)]);
        let failed = api.admit(one.clone()).await;
        let after = api.picture(source).await;
        run(format!(
            "DROP TRIGGER {name} ON intake_sources; DROP FUNCTION {name}();"
        ))
        .await;
        let Err(Unavailable(reason)) = failed else {
            panic!("{failed:?}");
        };
        assert!(
            reason.contains("503") && !reason.contains("disk"),
            "{reason}"
        );
        assert_eq!(after, Picture::default());
        assert!(api.admit(one).await.unwrap().durable());
    }

    /// Whatever is not an answer of this contract says nothing about the batch or the
    /// lease: an older replica without the routes, one with answers this build does not
    /// know, and an error in front of the API. A reader must neither acknowledge nor stop.
    #[tokio::test]
    async fn what_is_no_answer_is_tried_again() {
        let lease = Lease {
            tenant: Uuid::now_v7(),
            source: Uuid::now_v7(),
            generation: 1,
        };
        for (status, body) in [
            (
                404,
                json!({ "error": { "code": "not_found", "message": "no such route" } }),
            ),
            (413, json!("<html>")),
            (502, json!(null)),
            (200, json!({})),
            (200, json!({ "answer": "later", "lease": "later" })),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let answer = body.clone();
            let router = axum::Router::new().fallback(move || {
                let answer = answer.clone();
                async move {
                    let status = axum::http::StatusCode::from_u16(status).unwrap();
                    (status, axum::Json(answer))
                }
            });
            let server = tokio::spawn(async move { axum::serve(listener, router).await });
            let client = WorkerClient::new(url, "orbit_wk_test").unwrap();
            let intake = WorkerIntake::new(client, "one");
            let case = format!("{status} {body}");
            assert!(
                intake.admit(batch(&lease, 0, vec![])).await.is_err(),
                "{case}"
            );
            assert!(intake.checkpoint(&lease).await.is_err(), "{case}");
            assert!(intake.renew(&lease, false).await.is_err(), "{case}");
            assert!(
                matches!(
                    intake.acquire(lease.source).await,
                    Err(NotGranted::Unavailable(_))
                ),
                "{case}"
            );
            server.abort();
        }
    }
}
