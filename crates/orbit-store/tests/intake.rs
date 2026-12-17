//! Intake in PostgreSQL (#743, ADR 0024): every batch is answered as the contract's
//! reference admission answers it, under two replicas, takeovers and failures in the
//! middle of a transaction. Skipped unless `ORBIT_TEST_DATABASE_URL` is set.

use std::time::Duration;

use async_trait::async_trait;
use orbit_contracts::intake::testing::{
    assert_answers_like_the_reference, assert_source_contract_with, shapes, AdmissionUnderTest,
    FakeIssues, FakeLog, FakeQueue, FakeResources, Picture, StateRow,
};
use orbit_contracts::intake::{
    Admission, Admitted, Batch, BatchRefusal, Checkpoint, Gap, IntakeMode, Lease, Order, Position,
    Record, RecordRefusal, Revision, Scope, SourceDescriptor, Unavailable, INTAKE_CONTRACT_VERSION,
};
use orbit_store::intake::IntakeWorker;
use orbit_store::{Store, StoreError};
use serde_json::{json, Value};
use sqlx::types::Json;
use uuid::Uuid;

async fn store() -> Option<Store> {
    let url = orbit_store::test_database_url()?;
    let store = Store::connect(&url, 8).await.expect("connect");
    store.migrate().await.expect("migrate");
    Some(store)
}

async fn organization(store: &Store) -> Uuid {
    store
        .create_organization(
            &format!("intake-{}", Uuid::now_v7()),
            "Intake",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap()
        .id
}

async fn profile(store: &Store, org: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO worker_profiles (id, org_id, name, harness_kind) \
         VALUES ($1, $2, $3, 'mock') RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(org)
    .bind(format!("readers-{}", Uuid::now_v7()))
    .fetch_one(store.pool())
    .await
    .unwrap()
}

/// The store as the contract's suite sees it: batches of readers come from a worker of
/// the source's profile, deliveries from the platform itself.
struct Stored {
    store: Store,
    token: Uuid,
}

impl Stored {
    fn new(store: Store) -> Self {
        Self {
            store,
            token: Uuid::now_v7(),
        }
    }

    async fn worker(&self, source: Uuid) -> IntakeWorker {
        let (org_id, profile_id) = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
            "SELECT org_id, worker_profile_id FROM intake_sources WHERE id = $1",
        )
        .bind(source)
        .fetch_optional(self.store.pool())
        .await
        .unwrap()
        .unwrap_or_default();
        IntakeWorker {
            org_id,
            token_id: self.token,
            profile_id,
        }
    }
}

#[async_trait]
impl Admission for Stored {
    async fn checkpoint(&self, lease: &Lease) -> Result<Option<Checkpoint>, Unavailable> {
        let worker = self.worker(lease.source).await;
        self.store.intake_for_worker(worker).checkpoint(lease).await
    }
    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        if matches!(batch.order, Order::Delivery { .. }) {
            return self.store.admit(batch).await;
        }
        let worker = self.worker(batch.source).await;
        self.store.intake_for_worker(worker).admit(batch).await
    }
}

#[async_trait]
impl AdmissionUnderTest for Stored {
    async fn tenant(&self) -> Uuid {
        organization(&self.store).await
    }

    async fn add_source(&self, tenant: Uuid, descriptor: &SourceDescriptor) -> Uuid {
        let readers = profile(&self.store, tenant).await;
        self.store
            .create_intake_source(tenant, Some(readers), descriptor)
            .await
            .unwrap()
    }

    async fn take_lease(&self, source: Uuid) -> Lease {
        // Whoever holds it is gone for longer than its lease.
        sqlx::query(
            "UPDATE intake_sources SET lease_until = now() - interval '1 second' \
             WHERE id = $1 AND holder IS NOT NULL",
        )
        .bind(source)
        .execute(self.store.pool())
        .await
        .unwrap();
        let worker = self.worker(source).await;
        self.store
            .acquire_intake_lease(&worker, source, &format!("reader-{}", Uuid::now_v7()), 60)
            .await
            .unwrap()
            .expect("the lease had lapsed")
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

    async fn picture(&self, source: Uuid) -> Picture {
        let pool = self.store.pool();
        let mut picture = Picture::default();
        type Row = (String, Option<Json<Revision>>, bool, bool, Json<Value>);
        for (key, revision, present, attention, payload) in sqlx::query_as::<_, Row>(
            "SELECT key, revision, present, attention, payload FROM intake_records \
             WHERE source_id = $1",
        )
        .bind(source)
        .fetch_all(pool)
        .await
        .unwrap()
        {
            match revision {
                Some(revision) => {
                    let row = StateRow {
                        revision: revision.0,
                        present,
                        attention,
                        payload: payload.0,
                    };
                    picture.states.insert(key, row);
                }
                None => {
                    picture.events.insert(key, payload.0);
                }
            }
        }
        for (key, closed) in sqlx::query_as::<_, (String, bool)>(
            "SELECT key, closed_at IS NOT NULL FROM intake_openings WHERE source_id = $1",
        )
        .bind(source)
        .fetch_all(pool)
        .await
        .unwrap()
        {
            picture.work_opened += 1;
            if !closed {
                picture.open_work.insert(key);
            }
        }
        picture.gaps = sqlx::query_scalar::<_, Json<Gap>>(
            "SELECT gap FROM intake_gaps WHERE source_id = $1 ORDER BY id",
        )
        .bind(source)
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .map(|gap| gap.0)
        .collect();
        picture.rejected = sqlx::query_scalar::<_, String>(
            "SELECT refusal FROM intake_rejections WHERE source_id = $1 ORDER BY id",
        )
        .bind(source)
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .map(|name| serde_json::from_value::<RecordRefusal>(json!(name)).unwrap())
        .collect();
        let (sequence, position): (i64, Option<Json<Position>>) =
            sqlx::query_as("SELECT sequence, position FROM intake_sources WHERE id = $1")
                .bind(source)
                .fetch_one(pool)
                .await
                .unwrap();
        picture.checkpoint = Checkpoint {
            sequence: sequence as u64,
            position: position.map(|p| p.0),
        };
        picture
    }
}

fn event(key: &str, attention: bool) -> Record {
    Record::Event {
        key: key.into(),
        subject: None,
        attention,
        payload: json!({ "key": key }),
    }
}

/// A reader's batch of events that ends at `position`.
fn batch(lease: &Lease, after: u64, position: &str, records: Vec<Record>) -> Batch {
    Batch {
        contract: INTAKE_CONTRACT_VERSION,
        omitted: vec![],
        tenant: lease.tenant,
        source: lease.source,
        order: Order::Reader {
            generation: lease.generation,
            after,
        },
        scope: Scope::Changes,
        checkpoint: Some(Position(position.into())),
        gap: None,
        records,
    }
}

/// The suite every reader passes, with the database instead of the reference.
#[tokio::test]
async fn every_fake_reader_passes_the_suite_against_postgresql() {
    let Some(store) = store().await else { return };
    let admission = Stored::new(store);
    for limit in [7, 100] {
        assert_source_contract_with(&admission, || FakeLog::with(250), limit).await;
        assert_source_contract_with(&admission, || FakeQueue::with(250), limit).await;
        assert_source_contract_with(&admission, || FakeResources::with(40), limit).await;
        assert_source_contract_with(&admission, || FakeIssues::with(40), limit).await;
    }
}

/// The same batches to both, in the same order: the same answer to each, and the same
/// content after each.
#[tokio::test]
async fn postgresql_answers_every_batch_as_the_reference_does() {
    let Some(store) = store().await else { return };
    assert_answers_like_the_reference(&Stored::new(store)).await;
}

/// Two replicas hand over at the same moment, from the same checkpoint.
#[tokio::test]
async fn of_two_batches_for_one_place_one_is_stored() {
    let Some(store) = store().await else { return };
    let real = Stored::new(store);
    let tenant = real.tenant().await;
    // The same worker token behind another pool, as when a retry reaches another replica.
    let other = Stored {
        store: crate::store().await.unwrap(),
        token: real.token,
    };
    for round in 0..20 {
        let source = real.add_source(tenant, &shapes::kafka()).await;
        let lease = real.take_lease(source).await;
        let one = batch(&lease, 0, "1", vec![event("a", true)]);
        // Another batch, or the same one whose answer was slow.
        let two = if round % 2 == 0 {
            batch(&lease, 0, "2", vec![event("a", true), event("b", true)])
        } else {
            one.clone()
        };
        let (first, second) = tokio::join!(real.admit(one), other.admit(two));
        let (first, second) = (first.unwrap(), second.unwrap());
        let stored = |answer: &Admitted| matches!(answer, Admitted::Stored(_));
        assert!(stored(&first) != stored(&second), "{first:?} {second:?}");
        let late = if stored(&first) { &second } else { &first };
        if round % 2 == 0 {
            assert!(matches!(late, Admitted::Behind { sequence: 1, .. }));
        } else {
            assert_eq!(late, &Admitted::Duplicate);
        }
        let picture = real.picture(source).await;
        assert_eq!(picture.checkpoint.sequence, 1);
        assert_eq!(picture.work_opened, picture.events.len());
    }
    // One delivery, sent twice at once, is stored once.
    for _ in 0..10 {
        let source = real.add_source(tenant, &shapes::webhook()).await;
        let delivery = Batch {
            order: Order::Delivery { id: "d-1".into() },
            checkpoint: None,
            ..batch(
                &Lease {
                    tenant,
                    source,
                    generation: 0,
                },
                0,
                "",
                vec![event("evt-1", true)],
            )
        };
        let (a, b) = tokio::join!(real.admit(delivery.clone()), other.admit(delivery));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert!(a.durable() && b.durable());
        assert!((a == Admitted::Duplicate) != (b == Admitted::Duplicate));
        assert_eq!(real.picture(source).await.work_opened, 1);
    }
}

/// A takeover that has begun is waited for: a batch is not stored under a lease that is
/// being taken away.
#[tokio::test]
async fn a_batch_waits_for_a_takeover_and_is_fenced_by_it() {
    let Some(store) = store().await else { return };
    let real = Stored::new(store.clone());
    let tenant = real.tenant().await;
    let source = real.add_source(tenant, &shapes::kafka()).await;
    let old = real.take_lease(source).await;
    let mut takeover = store.pool().begin().await.unwrap();
    sqlx::query(
        "UPDATE intake_sources SET generation = generation + 1, holder = 'next' WHERE id = $1",
    )
    .bind(source)
    .execute(&mut *takeover)
    .await
    .unwrap();
    let late = batch(&old, 0, "1", vec![event("a", true)]);
    let admitting = tokio::spawn({
        let store = store.clone();
        async move { store.admit(late).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!admitting.is_finished(), "it did not wait for the takeover");
    takeover.commit().await.unwrap();
    assert_eq!(
        admitting.await.unwrap().unwrap(),
        Admitted::Fenced {
            generation: old.generation + 1
        }
    );
    assert_eq!(real.picture(source).await, Picture::default());
    assert_eq!(store.checkpoint(&old).await.unwrap(), None);
}

/// The last write of the transaction fails: nothing of the batch is there, and the same
/// batch is stored afterwards.
#[tokio::test]
async fn a_failure_in_the_middle_leaves_nothing() {
    let Some(store) = store().await else { return };
    let real = Stored::new(store.clone());
    let tenant = real.tenant().await;
    let source = real.add_source(tenant, &shapes::kubernetes()).await;
    let lease = real.take_lease(source).await;
    let state = |key: &str| Record::State {
        key: key.into(),
        revision: Revision::Opaque { value: "1".into() },
        present: true,
        attention: true,
        payload: Value::Null,
    };
    let whole = Batch {
        scope: Scope::Snapshot {
            id: "p1".into(),
            last: false,
        },
        gap: Some(Gap {
            after: None,
            reason: "too old".into(),
        }),
        ..batch(&lease, 0, "1", vec![state("a"), state(""), state("b")])
    };
    let name = format!("intake_fail_{}", source.simple());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION {name}() RETURNS trigger AS $$ BEGIN \
           IF NEW.id = '{source}' AND NEW.sequence > OLD.sequence THEN \
             RAISE EXCEPTION 'the disk is full'; END IF; \
           RETURN NEW; END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER {name} BEFORE UPDATE ON intake_sources \
           FOR EACH ROW EXECUTE FUNCTION {name}();"
    )))
    .execute(store.pool())
    .await
    .unwrap();
    let failed = store.admit(whole.clone()).await;
    let after = real.picture(source).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER {name} ON intake_sources; DROP FUNCTION {name}();"
    )))
    .execute(store.pool())
    .await
    .unwrap();
    // The reader is told that it failed and not what the database said.
    assert_eq!(failed, Err(Unavailable("storage failed".into())));
    assert_eq!(after, Picture::default());
    let Admitted::Stored(stored) = store.admit(whole).await.unwrap() else {
        panic!("not stored");
    };
    assert_eq!((stored.changed, stored.work_opened), (2, 2));
    let picture = real.picture(source).await;
    assert_eq!((picture.gaps.len(), picture.rejected.len()), (1, 1));
}

/// Who may hold a source, and what a lease that is gone can still do: nothing.
#[tokio::test]
async fn a_lease_is_held_by_one_reader_and_its_fence_only_grows() {
    let Some(store) = store().await else { return };
    let org = organization(&store).await;
    let readers = profile(&store, org).await;
    let source = store
        .create_intake_source(org, Some(readers), &shapes::kafka())
        .await
        .unwrap();
    let worker = IntakeWorker {
        org_id: org,
        token_id: Uuid::now_v7(),
        profile_id: Some(readers),
    };
    let acquire = |worker: IntakeWorker, id: &'static str| {
        let store = store.clone();
        async move { store.acquire_intake_lease(&worker, source, id, 60).await }
    };
    // Before anybody holds it, nobody writes: 0 is not a generation that was granted.
    let nobody = Lease {
        tenant: org,
        source,
        generation: 0,
    };
    let readers_side = store.intake_for_worker(worker);
    assert_eq!(readers_side.checkpoint(&nobody).await.unwrap(), None);
    let unheld = readers_side.admit(batch(&nobody, 0, "1", vec![])).await;
    assert_eq!(unheld.unwrap(), Admitted::Fenced { generation: 0 });

    let first = acquire(worker, "one").await.unwrap().unwrap();
    assert_eq!(acquire(worker, "two").await.unwrap(), None, "it is held");
    // A worker of the same profile that says it is "one" is not.
    let same_name = IntakeWorker {
        token_id: Uuid::now_v7(),
        ..worker
    };
    assert_eq!(acquire(same_name, "one").await.unwrap(), None);
    let renew = |worker: IntakeWorker, generation: u64, seconds: u64| {
        let store = store.clone();
        async move {
            store
                .renew_intake_lease(&worker, source, generation, seconds)
                .await
                .unwrap()
        }
    };
    let release = |worker: IntakeWorker, generation: u64| {
        let store = store.clone();
        async move {
            store
                .release_intake_lease(&worker, source, generation)
                .await
                .unwrap()
        }
    };
    assert!(renew(worker, first.generation, 60).await);
    // The same reader started again: its earlier self is fenced.
    let again = acquire(worker, "one").await.unwrap().unwrap();
    assert_eq!(again.generation, first.generation + 1);
    assert!(!renew(worker, first.generation, 60).await);
    assert!(!release(worker, first.generation).await);

    // Lapsed and taken by nobody: still its own.
    assert!(renew(worker, again.generation, 0).await);
    let answer = readers_side.admit(batch(&again, 0, "1", vec![])).await;
    assert!(answer.unwrap().durable());
    let second = acquire(worker, "two").await.unwrap().unwrap();
    assert!(!renew(worker, again.generation, 60).await);
    // The next one goes on where the last one stopped.
    assert_eq!(
        readers_side.checkpoint(&second).await.unwrap(),
        Some(Checkpoint {
            sequence: 1,
            position: Some(Position("1".into()))
        })
    );

    // Given back: what its holder still had on the way is not stored.
    assert!(release(worker, second.generation).await);
    assert!(!release(worker, second.generation).await);
    let late = batch(&second, 1, "2", vec![event("a", true)]);
    assert!(matches!(
        readers_side.admit(late).await.unwrap(),
        Admitted::Fenced { .. }
    ));
    let freed = Lease {
        generation: second.generation + 1,
        ..second
    };
    assert_eq!(readers_side.checkpoint(&freed).await.unwrap(), None);
    let third = acquire(worker, "three").await.unwrap().unwrap();
    assert!(third.generation > freed.generation);
    // The database keeps the fence, whoever writes.
    let back = sqlx::query("UPDATE intake_sources SET generation = 1 WHERE id = $1")
        .bind(source)
        .execute(store.pool())
        .await;
    assert!(back.is_err());
}

/// Knowing a source's id and its generation, which is a small number, is not enough.
#[tokio::test]
async fn a_source_is_read_by_the_workers_of_its_profile_only() {
    let Some(store) = store().await else { return };
    let org = organization(&store).await;
    let readers = profile(&store, org).await;
    let source = store
        .create_intake_source(org, Some(readers), &shapes::kafka())
        .await
        .unwrap();
    let worker = IntakeWorker {
        org_id: org,
        token_id: Uuid::now_v7(),
        profile_id: Some(readers),
    };
    let lease = store
        .acquire_intake_lease(&worker, source, "one", 60)
        .await
        .unwrap()
        .unwrap();
    let elsewhere = organization(&store).await;
    let other_token = IntakeWorker {
        token_id: Uuid::now_v7(),
        ..worker
    };
    let strangers = [
        IntakeWorker {
            profile_id: Some(profile(&store, org).await),
            ..worker
        },
        IntakeWorker {
            profile_id: None,
            ..worker
        },
        IntakeWorker {
            org_id: elsewhere,
            ..worker
        },
        IntakeWorker {
            org_id: elsewhere,
            profile_id: Some(profile(&store, elsewhere).await),
            ..other_token
        },
    ];
    let records = || vec![event("a", true)];
    for stranger in strangers {
        assert!(matches!(
            store
                .acquire_intake_lease(&stranger, source, "one", 60)
                .await,
            Err(StoreError::NotFound(_))
        ));
        let side = store.intake_for_worker(stranger);
        assert_eq!(
            side.admit(batch(&lease, 0, "1", records())).await.unwrap(),
            Admitted::Refused(BatchRefusal::UnknownSource),
            "{stranger:?}"
        );
    }
    // Of the same profile, and the lease is another's.
    assert!(matches!(
        store
            .intake_for_worker(other_token)
            .admit(batch(&lease, 0, "1", records()))
            .await
            .unwrap(),
        Admitted::Fenced { .. }
    ));
    for other in strangers.into_iter().chain([other_token]) {
        let side = store.intake_for_worker(other);
        assert_eq!(side.checkpoint(&lease).await.unwrap(), None, "{other:?}");
        let generation = lease.generation;
        let renewed = store.renew_intake_lease(&other, source, generation, 60);
        assert!(!renewed.await.unwrap(), "{other:?}");
        let released = store.release_intake_lease(&other, source, generation);
        assert!(!released.await.unwrap(), "{other:?}");
    }
    let wrong_tenant = Batch {
        tenant: elsewhere,
        ..batch(&lease, 0, "1", records())
    };
    let side = store.intake_for_worker(worker);
    assert_eq!(
        side.admit(wrong_tenant).await.unwrap(),
        Admitted::Refused(BatchRefusal::WrongTenant)
    );

    // A worker hands over no deliveries, also not for a source that receives them.
    let pushed = store
        .create_intake_source(org, Some(readers), &shapes::webhook())
        .await
        .unwrap();
    let delivery = Batch {
        order: Order::Delivery { id: "d-1".into() },
        source: pushed,
        checkpoint: None,
        ..batch(&lease, 0, "", records())
    };
    assert!(matches!(
        side.admit(delivery.clone()).await.unwrap(),
        Admitted::Refused(BatchRefusal::NotDeclared { .. })
    ));
    assert!(store.admit(delivery).await.unwrap().durable());

    // A profile of another organization reads nothing here.
    let foreign = profile(&store, elsewhere).await;
    assert!(matches!(
        store
            .create_intake_source(org, Some(foreign), &shapes::kafka())
            .await,
        Err(StoreError::NotFound(_))
    ));
    // A deleted profile closes its sources, also to a token that names no profile.
    sqlx::query("DELETE FROM worker_profiles WHERE id = $1")
        .bind(readers)
        .execute(store.pool())
        .await
        .unwrap();
    let orphan = IntakeWorker {
        profile_id: None,
        ..worker
    };
    for gone in [worker, orphan] {
        let side = store.intake_for_worker(gone);
        assert_eq!(side.checkpoint(&lease).await.unwrap(), None);
        assert_eq!(
            side.admit(batch(&lease, 0, "1", records())).await.unwrap(),
            Admitted::Refused(BatchRefusal::UnknownSource)
        );
        assert!(store
            .acquire_intake_lease(&gone, source, "one", 60)
            .await
            .is_err());
    }
}

#[tokio::test]
async fn a_source_is_consistent_and_goes_with_its_organization() {
    let Some(store) = store().await else { return };
    let real = Stored::new(store.clone());
    let org = organization(&store).await;
    let contradicts = SourceDescriptor {
        modes: vec![],
        ..shapes::kafka()
    };
    assert!(matches!(
        store.create_intake_source(org, None, &contradicts).await,
        Err(StoreError::Invalid(_))
    ));
    let source = real.add_source(org, &shapes::kafka()).await;
    let lease = real.take_lease(source).await;
    let records = vec![event("a", true), event("", false)];
    let mut full = batch(&lease, 0, "1", records);
    full.gap = Some(Gap {
        after: None,
        reason: "gone".into(),
    });
    assert!(store.admit(full).await.unwrap().durable());
    // Needing attention again after it was closed is the next occurrence of the key.
    let again = real.add_source(org, &shapes::kubernetes()).await;
    let lease = real.take_lease(again).await;
    for (after, revision) in ["1", "2", "1"].into_iter().enumerate() {
        let state = Record::State {
            key: "pod".into(),
            revision: Revision::Opaque {
                value: revision.into(),
            },
            present: true,
            attention: true,
            payload: Value::Null,
        };
        let answer = store
            .admit(batch(&lease, after as u64, "x", vec![state]))
            .await
            .unwrap();
        assert!(matches!(answer, Admitted::Stored(ref s) if s.work_opened == 1));
        sqlx::query("UPDATE intake_openings SET closed_at = now() WHERE source_id = $1")
            .bind(again)
            .execute(store.pool())
            .await
            .unwrap();
    }
    let occurrences: Vec<i64> = sqlx::query_scalar(
        "SELECT occurrence FROM intake_openings WHERE source_id = $1 ORDER BY occurrence",
    )
    .bind(again)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(occurrences, [1, 2, 3]);

    sqlx::query("DELETE FROM organizations WHERE id = $1")
        .bind(org)
        .execute(store.pool())
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM intake_sources WHERE id = $1) \
              + (SELECT count(*) FROM intake_records WHERE source_id = $1) \
              + (SELECT count(*) FROM intake_openings WHERE source_id = $1) \
              + (SELECT count(*) FROM intake_gaps WHERE source_id = $1) \
              + (SELECT count(*) FROM intake_rejections WHERE source_id = $1)",
    )
    .bind(source)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(left, 0);
}

/// What a sender reports while a reader draws a picture is in none of its parts, and is
/// not gone: neither a new key nor one that was known before.
#[tokio::test]
async fn a_delivery_while_a_picture_is_drawn_is_not_removed_by_it() {
    let Some(store) = store().await else { return };
    let real = Stored::new(store.clone());
    let tenant = real.tenant().await;
    let pushed = SourceDescriptor {
        kind: "issues.push".into(),
        modes: vec![IntakeMode::ScheduledRead, IntakeMode::Push],
        ..shapes::issue_poll()
    };
    let source = real.add_source(tenant, &pushed).await;
    let lease = real.take_lease(source).await;
    let state = |key: &str, value: u64| Record::State {
        key: key.into(),
        revision: Revision::Ordered { value },
        present: true,
        attention: false,
        payload: Value::Null,
    };
    let part = |after: u64, id: &str, last: bool, records: Vec<Record>| Batch {
        scope: Scope::Snapshot {
            id: id.into(),
            last,
        },
        checkpoint: None,
        ..batch(&lease, after, "", records)
    };
    let all = ["a", "b", "c"].map(|key| state(key, 1)).to_vec();
    assert!(store
        .admit(part(0, "p1", true, all))
        .await
        .unwrap()
        .durable());
    let first = part(1, "p2", false, vec![state("a", 1)]);
    assert!(store.admit(first).await.unwrap().durable());
    // `b` is reported at the revision it had: nothing new, and it exists.
    let delivery = Batch {
        order: Order::Delivery { id: "d-1".into() },
        scope: Scope::Changes,
        ..part(0, "", false, vec![state("b", 1), state("new", 1)])
    };
    assert!(store.admit(delivery).await.unwrap().durable());
    let Admitted::Stored(stored) = store.admit(part(2, "p2", true, vec![])).await.unwrap() else {
        panic!("not stored");
    };
    assert_eq!(stored.gone, 1);
    let present: Vec<String> = real
        .picture(source)
        .await
        .states
        .into_iter()
        .filter(|(_, row)| row.present)
        .map(|(key, _)| key)
        .collect();
    assert_eq!(present, ["a", "b", "new"]);
}

#[tokio::test]
async fn incidents_are_fenced_per_opening_and_survive_a_reader_restart() {
    use orbit_contracts::incident::{Advance, Phase, Severity};
    let Some(db) = store().await else { return };
    let real = Stored::new(db.clone());
    let tenant = real.tenant().await;
    let other = real.tenant().await;
    let owner = db
        .ensure_user(
            tenant,
            "owner@example.test",
            "Owner",
            orbit_domain::UserRole::Owner,
        )
        .await
        .unwrap();
    let source = real.add_source(tenant, &shapes::kubernetes()).await;
    let lease = real.take_lease(source).await;
    let observe = |after: u64, attention: bool| {
        batch(
            &lease,
            after,
            &after.to_string(),
            vec![Record::State {
                key: "pod-uid".into(),
                revision: Revision::Opaque {
                    value: after.to_string(),
                },
                present: true,
                attention,
                payload: Value::Null,
            }],
        )
    };
    let first = observe(0, true);
    let (a, b) = tokio::join!(real.admit(first.clone()), real.admit(first));
    assert!(a.unwrap().durable() && b.unwrap().durable());
    let ids = || async {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM incidents WHERE org_id=$1 AND source_id=$2 ORDER BY occurrence",
        )
        .bind(tenant)
        .bind(source)
        .fetch_all(db.pool())
        .await
        .unwrap()
    };
    let id = ids().await;
    assert_eq!(id.len(), 1);
    let id = id[0];
    assert!(db.incident_history(other, id).await.unwrap().is_empty());
    let investigate = Advance {
        owner: owner.id,
        expected_version: 1,
        observed_sequence: 1,
        phase: Phase::Investigating,
        severity: Severity::Warning,
    };
    assert!(matches!(
        db.advance_incident(other, id, &investigate).await,
        Err(StoreError::NotFound(_))
    ));
    let replica = store().await.unwrap();
    let (a, b) = tokio::join!(
        db.advance_incident(tenant, id, &investigate),
        replica.advance_incident(tenant, id, &investigate)
    );
    assert!(matches!(
        (a, b),
        (Ok(2), Err(StoreError::Conflict(_))) | (Err(StoreError::Conflict(_)), Ok(2))
    ));
    let observing = Advance {
        expected_version: 2,
        phase: Phase::Observing,
        ..investigate
    };
    replica
        .advance_incident(tenant, id, &observing)
        .await
        .unwrap();
    let mut resolve = Advance {
        expected_version: 3,
        phase: Phase::Resolved,
        ..observing
    };
    assert!(db.advance_incident(tenant, id, &resolve).await.is_err());
    assert!(real.admit(observe(1, false)).await.unwrap().durable());
    assert!(db.advance_incident(tenant, id, &resolve).await.is_err());
    resolve.observed_sequence = 2;
    assert_eq!(db.advance_incident(tenant, id, &resolve).await.unwrap(), 4);
    let history = replica.incident_history(tenant, id).await.unwrap();
    assert_eq!(
        history.iter().map(|t| t.phase.as_str()).collect::<Vec<_>>(),
        ["open", "investigating", "observing", "resolved"]
    );
    assert!(real.admit(observe(2, true)).await.unwrap().durable());
    let both = ids().await;
    assert_eq!(both.len(), 2);
    assert_eq!(
        db.incident_history(tenant, both[1]).await.unwrap()[0].phase,
        "reopened"
    );
}
