//! Intake in PostgreSQL (#743, ADR 0024): every batch is answered as the contract's
//! reference admission answers it, under two replicas, takeovers and failures in the
//! middle of a transaction. Skipped unless `ORBIT_TEST_DATABASE_URL` is set.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use orbit_contracts::intake::testing::{
    assert_source_contract_with, shapes, AdmissionUnderTest, FakeIssues, FakeLog, FakeQueue,
    FakeResources, Picture, ReferenceAdmission, StateRow,
};
use orbit_contracts::intake::{
    Admission, Admitted, Batch, BatchRefusal, Checkpoint, Gap, IntakeMode, Lease, Order, Position,
    Record, RecordKind, RecordRefusal, Revision, Revisions, Scope, SourceDescriptor, Unavailable,
    INTAKE_CONTRACT_VERSION, MAX_RECORD_BYTES,
};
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

/// The store as the contract's suite sees it.
struct Stored(Store);

#[async_trait]
impl Admission for Stored {
    async fn checkpoint(&self, lease: &Lease) -> Result<Option<Checkpoint>, Unavailable> {
        self.0.checkpoint(lease).await
    }
    async fn admit(&self, batch: Batch) -> Result<Admitted, Unavailable> {
        self.0.admit(batch).await
    }
}

#[async_trait]
impl AdmissionUnderTest for Stored {
    async fn tenant(&self) -> Uuid {
        organization(&self.0).await
    }

    async fn add_source(&self, tenant: Uuid, descriptor: &SourceDescriptor) -> Uuid {
        self.0
            .create_intake_source(tenant, descriptor)
            .await
            .unwrap()
    }

    async fn take_lease(&self, source: Uuid) -> Lease {
        // Whoever holds it is gone for longer than its lease.
        let org: Uuid = sqlx::query_scalar(
            "UPDATE intake_sources SET lease_until = CASE WHEN holder IS NULL THEN NULL \
             ELSE now() - interval '1 second' END WHERE id = $1 RETURNING org_id",
        )
        .bind(source)
        .fetch_one(self.0.pool())
        .await
        .unwrap();
        self.0
            .acquire_intake_lease(org, source, &format!("reader-{}", Uuid::now_v7()), 60)
            .await
            .unwrap()
            .expect("the lease had lapsed")
    }

    async fn picture(&self, source: Uuid) -> Picture {
        let pool = self.0.pool();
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
    let admission = Stored(store);
    for limit in [7, 100] {
        assert_source_contract_with(&admission, || FakeLog::with(250), limit).await;
        assert_source_contract_with(&admission, || FakeQueue::with(250), limit).await;
        assert_source_contract_with(&admission, || FakeResources::with(40), limit).await;
        assert_source_contract_with(&admission, || FakeIssues::with(40), limit).await;
    }
}

/// A small generator with a fixed seed: a failure is the same failure again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % sides
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.roll(n) == 0
    }
}

fn any_record(dice: &mut Dice, descriptor: &SourceDescriptor) -> Record {
    let key = match dice.roll(25) {
        0 => String::new(),
        1 => "a\u{0}b".into(),
        _ => format!("k{}", dice.roll(8)),
    };
    let payload = match dice.roll(15) {
        0 => json!("x".repeat(MAX_RECORD_BYTES)),
        // Valid JSON that `jsonb` does not hold.
        1 => json!({ "text": "a\u{0}b", "\u{0}": 1 }),
        n => json!({ "n": n, "half": 0.5 }),
    };
    // Now and then a record of the other kind.
    let event = (descriptor.records == RecordKind::Event) != dice.one_in(20);
    if event {
        return Record::Event {
            key,
            subject: dice.one_in(3).then(|| "customer\u{0}1".into()),
            attention: dice.one_in(2),
            payload,
        };
    }
    let value = dice.roll(6);
    let ordered = (descriptor.revisions != Revisions::Opaque) != dice.one_in(20);
    Record::State {
        key,
        revision: if ordered {
            // Also numbers a signed column does not hold.
            Revision::Ordered {
                value: if value == 5 { u64::MAX } else { value },
            }
        } else {
            Revision::Opaque {
                value: format!("rv\u{0}{value}"),
            }
        },
        present: !dice.one_in(4),
        attention: dice.one_in(2),
        payload,
    }
}

/// The same batches to both, in the same order: the same answer to each, and the same
/// content after each.
#[tokio::test]
async fn postgresql_answers_every_batch_as_the_reference_does() {
    let Some(store) = store().await else { return };
    let real = Stored(store);
    let tenant = real.tenant().await;
    let pushed = SourceDescriptor {
        kind: "issues.push".into(),
        modes: vec![IntakeMode::ScheduledRead, IntakeMode::Push],
        ..shapes::issue_poll()
    };
    let descriptors = [
        shapes::kubernetes(),
        shapes::kafka(),
        shapes::webhook(),
        shapes::issue_poll(),
        pushed,
    ];
    let mut answers: BTreeMap<&str, usize> = BTreeMap::new();
    let mut changes = [0_usize; 4];
    for (n, descriptor) in descriptors.iter().cycle().take(15).enumerate() {
        let seed = 0x9E37_79B9 + n as u64;
        let dice = &mut Dice(seed);
        let reference = ReferenceAdmission::new();
        let pairs = (
            reference.add_source(tenant, descriptor.clone()).unwrap(),
            real.add_source(tenant, descriptor).await,
        );
        // The source's id is part of a batch and differs between the two.
        let mut generation = 0;
        let mut last: Option<Batch> = None;
        for step in 0..60 {
            if dice.one_in(12) {
                generation = AdmissionUnderTest::take_lease(&reference, pairs.0)
                    .await
                    .generation;
                assert_eq!(real.take_lease(pairs.1).await.generation, generation);
            }
            if dice.one_in(6) {
                let key = format!("k{}", dice.roll(8));
                let closed = sqlx::query(
                    "UPDATE intake_openings SET closed_at = now() \
                     WHERE source_id = $1 AND key = $2 AND closed_at IS NULL",
                )
                .bind(pairs.1)
                .bind(&key)
                .execute(real.0.pool())
                .await
                .unwrap()
                .rows_affected();
                assert_eq!(reference.close_work(pairs.0, &key), closed == 1);
            }
            let sequence = reference.picture(pairs.0).checkpoint.sequence;
            let push =
                descriptor.has(IntakeMode::Push) && (descriptor.modes.len() == 1 || dice.one_in(2));
            let fresh = Batch {
                contract: INTAKE_CONTRACT_VERSION,
                tenant: if dice.one_in(40) { Uuid::nil() } else { tenant },
                source: pairs.0,
                order: if push {
                    Order::Delivery {
                        id: format!("d{}", dice.roll(40)),
                    }
                } else {
                    Order::Reader {
                        generation: generation.saturating_sub(u64::from(dice.one_in(15))),
                        after: match dice.roll(15) {
                            0 => sequence.saturating_sub(1),
                            1 => sequence + 1,
                            2 => u64::MAX,
                            _ => sequence,
                        },
                    }
                },
                scope: if !push && descriptor.has(IntakeMode::ScheduledRead) && !dice.one_in(3) {
                    Scope::Snapshot {
                        id: format!("p{}", dice.roll(2)),
                        last: dice.one_in(3),
                    }
                } else {
                    Scope::Changes
                },
                checkpoint: (!push && descriptor.positions && !dice.one_in(3))
                    .then(|| Position(format!("at\u{0}{step}"))),
                gap: (!push && descriptor.detects_loss && dice.one_in(8)).then(|| Gap {
                    after: Some(Position(format!("at{step}"))),
                    reason: "gone\u{0}".into(),
                }),
                records: (0..dice.roll(6))
                    .map(|_| any_record(dice, descriptor))
                    .collect(),
            };
            // Now and then the batch before comes again.
            let given = match &last {
                Some(before) if dice.one_in(6) => before.clone(),
                _ => fresh,
            };
            last = Some(given.clone());
            let expected = reference.admit(given.clone()).await.unwrap();
            let answer = real
                .admit(Batch {
                    source: pairs.1,
                    ..given.clone()
                })
                .await
                .unwrap();
            assert_eq!(answer, expected, "seed {seed} step {step}: {given:?}");
            assert_eq!(
                real.picture(pairs.1).await,
                reference.picture(pairs.0),
                "seed {seed} step {step}: {given:?}"
            );
            *answers
                .entry(match &answer {
                    Admitted::Stored(stored) => {
                        changes[0] += stored.gone;
                        changes[1] += stored.unchanged;
                        changes[2] += stored.work_opened;
                        changes[3] += stored.rejected.len();
                        "stored"
                    }
                    Admitted::Duplicate => "duplicate",
                    Admitted::Fenced { .. } => "fenced",
                    Admitted::Behind { .. } => "behind",
                    Admitted::Refused(_) => "refused",
                })
                .or_default() += 1;
        }
    }
    // The dice reached every answer and every kind of change, or this shows little.
    assert_eq!(answers.len(), 5, "{answers:?}");
    assert!(answers.values().all(|n| *n >= 5), "{answers:?}");
    assert!(changes.iter().all(|n| *n >= 10), "{changes:?}");
}

/// Two replicas hand over at the same moment, from the same checkpoint.
#[tokio::test]
async fn of_two_batches_for_one_place_one_is_stored() {
    let Some(store) = store().await else { return };
    let real = Stored(store);
    let tenant = real.tenant().await;
    let other = Stored(crate::store().await.unwrap());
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
    let real = Stored(store.clone());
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
    let real = Stored(store.clone());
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
    let source = store
        .create_intake_source(org, &shapes::kafka())
        .await
        .unwrap();
    let acquire = |holder: &'static str| {
        let store = store.clone();
        async move {
            store
                .acquire_intake_lease(org, source, holder, 60)
                .await
                .unwrap()
        }
    };
    // Before anybody holds it, nobody writes: 0 is not a generation that was granted.
    let nobody = Lease {
        tenant: org,
        source,
        generation: 0,
    };
    assert_eq!(store.checkpoint(&nobody).await.unwrap(), None);
    let unheld = store.admit(batch(&nobody, 0, "1", vec![])).await.unwrap();
    assert_eq!(unheld, Admitted::Fenced { generation: 0 });

    let first = acquire("one").await.unwrap();
    assert_eq!(acquire("two").await, None, "somebody holds it");
    assert!(store.renew_intake_lease(&first, 60).await.unwrap());
    // The same reader started again: its earlier self is fenced.
    let again = acquire("one").await.unwrap();
    assert_eq!(again.generation, first.generation + 1);
    assert!(!store.renew_intake_lease(&first, 60).await.unwrap());
    assert!(!store.release_intake_lease(&first).await.unwrap());

    // Lapsed and taken by nobody: still its own.
    assert!(store.renew_intake_lease(&again, -10).await.unwrap());
    let answer = store.admit(batch(&again, 0, "1", vec![])).await.unwrap();
    assert!(answer.durable());
    assert!(store.renew_intake_lease(&again, -10).await.unwrap());
    let second = acquire("two").await.unwrap();
    assert!(!store.renew_intake_lease(&again, 60).await.unwrap());
    // The next one goes on where the last one stopped.
    assert_eq!(
        store.checkpoint(&second).await.unwrap(),
        Some(Checkpoint {
            sequence: 1,
            position: Some(Position("1".into()))
        })
    );

    // Given back: what its holder still had on the way is not stored.
    assert!(store.release_intake_lease(&second).await.unwrap());
    assert!(!store.release_intake_lease(&second).await.unwrap());
    let late = batch(&second, 1, "2", vec![event("a", true)]);
    assert!(matches!(
        store.admit(late).await.unwrap(),
        Admitted::Fenced { .. }
    ));
    let freed = Lease {
        generation: second.generation + 1,
        ..second
    };
    assert_eq!(store.checkpoint(&freed).await.unwrap(), None);
    assert!(acquire("three").await.unwrap().generation > freed.generation);

    // Another organization neither holds it nor reads where it stands.
    let stranger = organization(&store).await;
    assert_eq!(
        store
            .acquire_intake_lease(stranger, source, "one", 60)
            .await
            .unwrap(),
        None
    );
    let held = acquire("three").await.unwrap();
    let elsewhere = Lease {
        tenant: stranger,
        ..held
    };
    assert_eq!(store.checkpoint(&elsewhere).await.unwrap(), None);
    assert!(!store.renew_intake_lease(&elsewhere, 60).await.unwrap());
    assert!(!store.release_intake_lease(&elsewhere).await.unwrap());
    assert_eq!(
        store
            .admit(batch(&elsewhere, 1, "2", vec![]))
            .await
            .unwrap(),
        Admitted::Refused(BatchRefusal::WrongTenant)
    );
    // The database keeps the fence, whoever writes.
    let back = sqlx::query("UPDATE intake_sources SET generation = 1 WHERE id = $1")
        .bind(source)
        .execute(store.pool())
        .await;
    assert!(back.is_err());
}

#[tokio::test]
async fn a_source_is_consistent_and_goes_with_its_organization() {
    let Some(store) = store().await else { return };
    let real = Stored(store.clone());
    let org = organization(&store).await;
    let contradicts = SourceDescriptor {
        modes: vec![],
        ..shapes::kafka()
    };
    assert!(matches!(
        store.create_intake_source(org, &contradicts).await,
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
    let real = Stored(store.clone());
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
