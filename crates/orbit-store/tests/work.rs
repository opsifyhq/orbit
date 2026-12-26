//! Work in PostgreSQL (#739, ADR 0026): idempotent admission, one holder, fenced
//! writes, replay without events. Skipped unless `ORBIT_TEST_DATABASE_URL` is set.
//!
//! Every claim and recovery here is limited to the test's own organization: the
//! database is shared with the tests beside it.

use std::sync::Arc;

use base64::Engine;
use chrono::{Duration, Utc};
use futures::future::join_all;
use orbit_contracts::work::{Admit, AttemptEnd, Found, WorkKey};
use orbit_contracts::work_contract::{SourceRef, SubjectRef};
use orbit_security::SecretCipher;
use orbit_store::work::{admit_work_in, Admitted, Claimed, Fence, NewWork, Started};
use orbit_store::{Store, StoreError, WorkItem};
use serde_json::{json, Value};
use uuid::Uuid;

struct World {
    store: Store,
    org: Uuid,
}

async fn world() -> Option<World> {
    let url = orbit_store::test_database_url()?;
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let cipher = Arc::new(SecretCipher::from_base64_key(&key).unwrap());
    let store = Store::connect(&url, 16)
        .await
        .expect("connect")
        .with_cipher(cipher);
    store.migrate().await.expect("migrate");
    let org = store
        .create_organization(
            &format!("work-{}", Uuid::now_v7()),
            "Work",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    Some(World { store, org: org.id })
}

/// One time a responsibility's cadence came due.
fn tick(world: &World, duty: Uuid, at: &str) -> (WorkKey, Value, Value) {
    let source = SourceRef::Cadence {
        responsibility: duty,
        occurrence: at.into(),
    };
    let subject = SubjectRef::None {};
    (
        WorkKey::of(world.org, &source, &subject, None).unwrap(),
        serde_json::to_value(&source).unwrap(),
        serde_json::to_value(&subject).unwrap(),
    )
}

/// One report of an event source about one object.
fn report(world: &World, source: Uuid, object: &str, occurrence: &str) -> (WorkKey, Value, Value) {
    let source = SourceRef::Event {
        source,
        occurrence: occurrence.into(),
    };
    let subject: SubjectRef = serde_json::from_value(json!({
        "kind": "cluster_resource",
        "resource": {
            "tenant": world.org,
            "cluster": { "server": "https://k8s.example:6443", "uid": "c1" },
            "namespace": "shop", "group": "", "kind": "Pod", "name": object, "uid": object
        }
    }))
    .unwrap();
    (
        WorkKey::of(world.org, &source, &subject, None).unwrap(),
        serde_json::to_value(&source).unwrap(),
        serde_json::to_value(&subject).unwrap(),
    )
}

fn new<'a>(parts: &'a (WorkKey, Value, Value), max_attempts: i32) -> NewWork<'a> {
    NewWork {
        key: &parts.0,
        source_ref: &parts.1,
        subject: &parts.2,
        title: "Test work",
        owner_user_id: None,
        responsibility: None,
        request: None,
        max_attempts,
        admit: Admit::Queued,
        reason: None,
    }
}

impl World {
    async fn queued(&self, max_attempts: i32) -> WorkItem {
        let parts = tick(self, Uuid::now_v7(), "2026-12-14T06:00:00Z");
        match self
            .store
            .admit_work(&new(&parts, max_attempts))
            .await
            .unwrap()
        {
            Admitted::Stored(item) => item,
            other => panic!("{other:?}"),
        }
    }

    async fn claim(&self, holder: &str, lease_secs: i64) -> Option<Claimed> {
        self.store
            .claim_work(Some(self.org), holder, lease_secs)
            .await
            .unwrap()
    }

    async fn get(&self, id: Uuid) -> WorkItem {
        self.store.get_work(self.org, id).await.unwrap()
    }

    /// The events of its history, in order, as `event>state`.
    async fn history(&self, id: Uuid) -> Vec<String> {
        self.store
            .list_work_transitions(self.org, id)
            .await
            .unwrap()
            .into_iter()
            .map(|t| format!("{}>{}", t.event, t.to_state))
            .collect()
    }

    async fn count(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM work_items WHERE org_id = $1")
            .bind(self.org)
            .fetch_one(self.store.pool())
            .await
            .unwrap()
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, StoreError>) -> String {
    match result {
        Err(StoreError::Conflict(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn state(item: &WorkItem) -> (&str, Option<&str>) {
    (item.state.as_str(), item.outcome.as_deref())
}

#[tokio::test]
async fn two_replicas_that_admit_at_once_open_one_piece_of_work() {
    let Some(world) = world().await else {
        return;
    };
    // The same occurrence, sixteen times at once.
    let parts = tick(&world, Uuid::now_v7(), "2026-12-14T06:00:00Z");
    let answers = join_all((0..16).map(|_| {
        let (store, parts) = (&world.store, &parts);
        async move { store.admit_work(&new(parts, 3)).await }
    }))
    .await;
    let stored: Vec<_> = answers
        .iter()
        .map(|answer| answer.as_ref().unwrap())
        .filter(|answer| answer.stored())
        .collect();
    assert_eq!(stored.len(), 1, "{answers:?}");
    let id = stored[0].item().id;
    for answer in &answers {
        let answer = answer.as_ref().unwrap();
        assert!(matches!(
            answer,
            Admitted::Stored(_) | Admitted::Duplicate(_)
        ));
        assert_eq!(answer.item().id, id);
    }
    assert_eq!(world.count().await, 1);
    assert_eq!(world.history(id).await, ["admit>queued"]);
    // The same instant written in another zone is the same occurrence.
    let SourceRef::Cadence { responsibility, .. } =
        serde_json::from_value::<SourceRef>(parts.1.clone()).unwrap()
    else {
        unreachable!()
    };
    let again = tick(&world, responsibility, "2026-12-14T07:00:00+01:00");
    assert!(matches!(
        world.store.admit_work(&new(&again, 3)).await.unwrap(),
        Admitted::Duplicate(_)
    ));
    // A one-off task has no standing duty: the person who asks gives its key, and
    // asking twice is asking once.
    let asked = SourceRef::Manual {
        requested_by: Uuid::now_v7(),
    };
    let none = SubjectRef::None {};
    let manual = (
        WorkKey::of(world.org, &asked, &none, Some("report-2026-50")).unwrap(),
        serde_json::to_value(&asked).unwrap(),
        serde_json::to_value(&none).unwrap(),
    );
    let one_off = world.store.admit_work(&new(&manual, 3)).await.unwrap();
    assert!(one_off.stored() && one_off.item().responsibility_id.is_none());
    assert!(matches!(
        world.store.admit_work(&new(&manual, 3)).await.unwrap(),
        Admitted::Duplicate(_)
    ));
    world
        .store
        .cancel_work(world.org, one_off.item().id, None, None)
        .await
        .unwrap();
    // Another time is other work.
    let later = tick(&world, responsibility, "2026-12-14T07:00:00Z");
    assert!(world
        .store
        .admit_work(&new(&later, 3))
        .await
        .unwrap()
        .stored());

    // A source that reports on a resource: twelve different occurrences about one
    // object at once open one piece of work.
    let source = Uuid::now_v7();
    let reports: Vec<_> = (0..12)
        .map(|n| report(&world, source, "cart-1", &format!("rv-{n}")))
        .collect();
    let answers = join_all(reports.iter().map(|parts| {
        let store = &world.store;
        async move { store.admit_work(&new(parts, 3)).await.unwrap() }
    }))
    .await;
    let opened: Vec<_> = answers.iter().filter(|answer| answer.stored()).collect();
    assert_eq!(opened.len(), 1, "{answers:?}");
    let open = opened[0].item().clone();
    for answer in &answers {
        match answer {
            Admitted::Stored(_) => {}
            Admitted::AlreadyOpen(item) => assert_eq!(item.id, open.id),
            Admitted::Duplicate(_) => panic!("no occurrence was sent twice"),
        }
    }
    // Another object of the same source is other work.
    let other = report(&world, source, "cart-2", "rv-0");
    assert!(world
        .store
        .admit_work(&new(&other, 3))
        .await
        .unwrap()
        .stored());
    // Once the first is settled, a new occurrence opens work again, and the
    // occurrence that opened the first is still a duplicate: it opens nothing.
    world
        .store
        .cancel_work(world.org, open.id, None, None)
        .await
        .unwrap();
    let next = report(&world, source, "cart-1", "rv-99");
    let reopened = world.store.admit_work(&new(&next, 3)).await.unwrap();
    assert!(reopened.stored());
    let first = reports
        .iter()
        .find(|parts| parts.0.occurrence == open.occurrence)
        .unwrap();
    match world.store.admit_work(&new(first, 3)).await.unwrap() {
        Admitted::Duplicate(item) => assert_eq!(state(&item), ("settled", Some("cancelled"))),
        other => panic!("{other:?}"),
    }
    // The cancelled one cannot be reopened while the newer one is open: that would
    // be two. It is refused, and nothing changed.
    let message = refused(world.store.reopen_work(world.org, open.id, None).await);
    assert!(message.contains("same resource"), "{message}");
    assert_eq!(
        state(&world.get(open.id).await),
        ("settled", Some("cancelled"))
    );
    assert_eq!(
        world.history(open.id).await.last().unwrap(),
        "cancel>settled"
    );
    // The database holds both rules, whoever writes.
    let forced = sqlx::query(
        "INSERT INTO work_items (id, org_id, source, resource, occurrence, one_open_per_resource, \
             source_ref, subject, title, state, max_attempts) \
         SELECT gen_random_uuid(), org_id, source, resource, 'rv-forced', true, source_ref, \
                subject, title, 'queued', 3 FROM work_items WHERE id = $1",
    )
    .bind(reopened.item().id)
    .execute(world.store.pool())
    .await;
    assert!(
        forced.is_err(),
        "a second open piece of work for one resource"
    );
}

#[tokio::test]
async fn a_crash_before_or_after_admission_leaves_one_piece_of_work() {
    let Some(world) = world().await else {
        return;
    };
    let parts = tick(&world, Uuid::now_v7(), "2026-12-14T06:00:00Z");
    // The process stops after the statement and before the commit: nothing is there.
    {
        let mut tx = world.store.begin().await.unwrap();
        assert!(admit_work_in(&mut tx, &new(&parts, 3))
            .await
            .unwrap()
            .stored());
        drop(tx);
    }
    assert_eq!(world.count().await, 0);
    // The next process replays the same occurrence and admits it.
    let stored = world.store.admit_work(&new(&parts, 3)).await.unwrap();
    assert!(stored.stored());
    // It stops again, after the commit and before it could say so; the replay after
    // that changes nothing.
    for _ in 0..3 {
        match world.store.admit_work(&new(&parts, 3)).await.unwrap() {
            Admitted::Duplicate(item) => assert_eq!(item.id, stored.item().id),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(world.count().await, 1);
    assert_eq!(world.history(stored.item().id).await, ["admit>queued"]);

    // Work that is refused is admitted and closed in one step, so that the replay is
    // a duplicate and not a second refusal.
    let refused_parts = tick(&world, Uuid::now_v7(), "2026-12-14T06:00:00Z");
    let refuse = || NewWork {
        admit: Admit::Refused,
        reason: Some("work_contracts_not_run"),
        ..new(&refused_parts, 3)
    };
    let first = world.store.admit_work(&refuse()).await.unwrap();
    assert!(first.stored());
    assert_eq!(state(first.item()), ("settled", Some("refused")));
    assert_eq!(
        first.item().reason.as_deref(),
        Some("work_contracts_not_run")
    );
    assert!(first.item().settled_at.is_some());
    assert!(matches!(
        world.store.admit_work(&refuse()).await.unwrap(),
        Admitted::Duplicate(_)
    ));
    // Nothing claims it, and nobody reopens what was refused.
    assert!(
        world.claim("a", 60).await.is_some(),
        "the queued one is claimed"
    );
    assert!(world.claim("a", 60).await.is_none());
    refused(
        world
            .store
            .reopen_work(world.org, first.item().id, None)
            .await,
    );
}

/// #997: the leases of a pass are renewed in one statement, each only for its holder.
#[tokio::test]
async fn leases_are_renewed_together_and_a_lost_one_is_left_alone() {
    let Some(world) = world().await else {
        return;
    };
    let mut fences = Vec::new();
    for _ in 0..3 {
        world.queued(3).await;
        fences.push(world.claim("a", 10).await.unwrap().fence());
    }
    let before = world.get(fences[1].work_id).await.lease_until;
    fences[1].generation -= 1;
    assert_eq!(world.store.renew_work(&fences, 600).await.unwrap(), 2);
    let soon = Utc::now() + chrono::Duration::seconds(60);
    assert!(world.get(fences[0].work_id).await.lease_until.unwrap() > soon);
    assert_eq!(world.get(fences[1].work_id).await.lease_until, before);
    assert!(world.get(fences[2].work_id).await.lease_until.unwrap() > soon);
    assert_eq!(world.store.renew_work(&[], 600).await.unwrap(), 0);
}

#[tokio::test]
async fn work_has_one_holder_and_an_old_holder_writes_nothing() {
    let Some(world) = world().await else {
        return;
    };
    // Five pieces of work, twelve replicas claiming at once: five claims, no work
    // twice.
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(world.queued(3).await.id);
    }
    let claims = join_all((0..12).map(|n| {
        let world = &world;
        async move { world.claim(&format!("replica-{n}"), 60).await }
    }))
    .await;
    let mut claimed: Vec<Uuid> = claims.iter().flatten().map(|c| c.item.id).collect();
    claimed.sort();
    ids.sort();
    assert_eq!(claimed, ids);
    for claim in claims.iter().flatten() {
        assert_eq!((claim.item.generation, claim.attempt), (1, 1));
        assert_eq!(claim.item.attempts, 1);
        world
            .store
            .end_work_attempt(claim.fence(), AttemptEnd::Succeeded, None, None)
            .await
            .unwrap();
    }
    assert!(world.claim("late", 60).await.is_none());

    // A pass that could not follow some work leaves what was started there alone, and
    // takes back the rest.
    let (stuck, idle) = (world.queued(3).await, world.queued(3).await);
    let started = world.claim("gone", 0).await.unwrap();
    world.claim("gone", 0).await.unwrap();
    world
        .store
        .start_work_attempt(started.fence(), Started::default())
        .await
        .unwrap();
    let known = [started.item.id];
    let recover = |except| world.store.recover_lost_work(Some(world.org), except);
    assert_eq!(recover(None).await.unwrap(), 1);
    assert_eq!(recover(Some(&known[..])).await.unwrap(), 0);
    let world_ref = &world;
    let state_of = |id| async move { world_ref.get(id).await.state };
    let other = if started.item.id == stuck.id {
        idle.id
    } else {
        stuck.id
    };
    assert_eq!(state_of(started.item.id).await, "active");
    assert_eq!(state_of(other).await, "queued");
    assert_eq!(recover(Some(&[])).await.unwrap(), 1);
    assert_ne!(state_of(started.item.id).await, "active");
    let again = world.claim("again", 60).await.unwrap();
    assert_eq!(again.item.id, other);
    world
        .store
        .end_work_attempt(again.fence(), AttemptEnd::Succeeded, None, None)
        .await
        .unwrap();

    // A holder whose lease ran out before it started anything.
    let work = world.queued(3).await;
    let a = world.claim("a", 0).await.unwrap();
    assert_eq!(
        world.store.recover_work(Some(world.org)).await.unwrap(),
        (1, 0)
    );
    let taken_back = world.get(work.id).await;
    // Back in the queue; the attempt that never started is given back.
    assert_eq!(
        (taken_back.state.as_str(), taken_back.attempts),
        ("queued", 0)
    );
    assert_eq!(taken_back.generation, 2);
    assert!(taken_back.holder.is_none() && taken_back.lease_until.is_none());
    let b = world.claim("b", 60).await.unwrap();
    assert_eq!((b.item.id, b.item.generation, b.attempt), (work.id, 3, 2));

    // Everything the old holder may try is refused, and changes nothing.
    let stale = a.fence();
    let store = &world.store;
    assert_eq!(store.renew_work(&[stale], 60).await.unwrap(), 0);
    refused(store.start_work_attempt(stale, Started::default()).await);
    refused(
        store
            .end_work_attempt(stale, AttemptEnd::Succeeded, None, None)
            .await,
    );
    refused(store.wait_work(stale, Utc::now(), "later").await);
    refused(store.hand_off_work(stale, "a2", 60).await);
    // A fence that was never given is refused the same way.
    let invented = Fence {
        work_id: work.id,
        generation: 99,
    };
    refused(
        store
            .end_work_attempt(invented, AttemptEnd::Succeeded, None, None)
            .await,
    );
    let unchanged = world.get(work.id).await;
    assert_eq!(
        (
            unchanged.state.as_str(),
            unchanged.holder.as_deref(),
            unchanged.generation
        ),
        ("active", Some("b"), 3)
    );

    // A handoff: the new holder goes on with the same attempt, the old one is fenced.
    assert_eq!(store.renew_work(&[b.fence()], 60).await.unwrap(), 1);
    let handed = store.hand_off_work(b.fence(), "c", 60).await.unwrap();
    assert_eq!(
        (handed.holder.as_deref(), handed.generation, handed.attempts),
        (Some("c"), 4, 1)
    );
    refused(
        store
            .end_work_attempt(b.fence(), AttemptEnd::Succeeded, None, None)
            .await,
    );
    // The handoff names the new holder in the history, not as the work's reason.
    assert!(handed.reason.is_none(), "{:?}", handed.reason);
    let c = Fence {
        work_id: work.id,
        generation: handed.generation,
    };
    let done = store
        .end_work_attempt(c, AttemptEnd::Succeeded, None, None)
        .await
        .unwrap();
    assert_eq!(state(&done), ("settled", Some("completed")));
    // After it settled nobody holds it, the last holder included.
    assert_eq!(store.renew_work(&[c], 60).await.unwrap(), 0);
    assert_eq!(
        world.history(work.id).await,
        [
            "admit>queued",
            "claim>active",
            "lease_lost>queued",
            "claim>active",
            "handoff>active",
            "attempt_ended>settled"
        ]
    );
    let attempts = store.list_work_attempts(world.org, work.id).await.unwrap();
    assert_eq!(
        attempts
            .iter()
            .map(|a| (a.seq, a.holder.as_str(), a.result.as_deref()))
            .collect::<Vec<_>>(),
        [(1, "a", Some("lease_lost")), (2, "c", Some("succeeded"))]
    );

    // History is never rewritten, the fence never goes back, and work that is not
    // active has no holder: the database refuses each, whoever writes.
    for statement in [
        "UPDATE work_transitions SET to_state = 'queued' WHERE work_id = $1",
        "UPDATE work_items SET generation = generation - 1 WHERE id = $1",
        "UPDATE work_items SET holder = 'x', lease_until = now() WHERE id = $1",
        "UPDATE work_items SET state = 'queued' WHERE id = $1",
        "UPDATE work_items SET attempts = 99 WHERE id = $1",
    ] {
        let forced = sqlx::query(statement)
            .bind(work.id)
            .execute(store.pool())
            .await;
        assert!(forced.is_err(), "{statement}");
    }
}

/// #739: a handoff that races another handoff of the same fence, a cancellation or a
/// lost lease leaves one owner. Whatever order they land in, at most one handoff
/// wins, the work has at most one open attempt, and that attempt names the holder
/// and the fence the work names. The holder that gave it away writes nothing after.
#[tokio::test]
async fn a_handoff_that_races_a_cancel_or_a_lost_lease_leaves_one_owner() {
    let Some(world) = world().await else {
        return;
    };
    let store = &world.store;
    let open = |id: Uuid| async move {
        sqlx::query_as::<_, (Option<String>, i64)>(
            "SELECT holder, generation::bigint FROM work_attempts \
             WHERE work_id = $1 AND result IS NULL",
        )
        .bind(id)
        .fetch_all(store.pool())
        .await
        .unwrap()
    };
    let mut handed_on = 0;
    for round in 0..24 {
        let work = world.queued(3).await;
        // Odd rounds: the lease has already run out when the handoff is asked for.
        let lost = round % 2 == 1;
        let a = world.claim("a", if lost { 0 } else { 60 }).await.unwrap();
        assert_eq!(a.item.id, work.id);
        let fence = a.fence();
        let (to_b, to_c, cancelled, recovered) = tokio::join!(
            store.hand_off_work(fence, "b", 60),
            store.hand_off_work(fence, "c", 60),
            async {
                if lost {
                    None
                } else {
                    Some(
                        store
                            .cancel_work(world.org, work.id, Some("raced"), None)
                            .await,
                    )
                }
            },
            async {
                if lost {
                    Some(store.recover_work(Some(world.org)).await.unwrap())
                } else {
                    None
                }
            },
        );
        let won = [to_b.is_ok(), to_c.is_ok()]
            .iter()
            .filter(|won| **won)
            .count();
        assert!(won <= 1, "round {round}: both handoffs won");
        handed_on += won;
        let _ = (cancelled, recovered);

        let now = world.get(work.id).await;
        let attempts = open(work.id).await;
        assert!(attempts.len() <= 1, "round {round}: {attempts:?}");
        match (&now.holder, attempts.first()) {
            (Some(holder), Some((named, generation))) => {
                assert_eq!(named.as_deref(), Some(holder.as_str()), "round {round}");
                assert_eq!(*generation, now.generation, "round {round}");
                assert_eq!(now.state, "active", "round {round}");
                if won == 1 {
                    assert!(
                        ["b", "c"].contains(&holder.as_str()),
                        "round {round}: {holder}"
                    );
                }
            }
            (None, None) => assert_ne!(now.state, "active", "round {round}"),
            other => panic!("round {round}: holder and open attempt disagree: {other:?}, {now:?}"),
        }
        // The fence that was handed on, or lost, writes nothing any more.
        if won == 1 || now.generation != fence.generation {
            assert_eq!(store.renew_work(&[fence], 60).await.unwrap(), 0);
            refused(
                store
                    .end_work_attempt(fence, AttemptEnd::Succeeded, None, None)
                    .await,
            );
            assert_eq!(world.get(work.id).await.generation, now.generation);
        }
        // Leave nothing claimable for the next round.
        if now.holder.is_some() {
            let held = Fence {
                work_id: work.id,
                generation: now.generation,
            };
            store
                .end_work_attempt(held, AttemptEnd::Succeeded, None, None)
                .await
                .unwrap();
        } else if now.state != "settled" {
            let _ = store
                .cancel_work(world.org, work.id, Some("done"), None)
                .await;
            if let Some(again) = world.claim("sweep", 60).await {
                store
                    .end_work_attempt(again.fence(), AttemptEnd::Succeeded, None, None)
                    .await
                    .unwrap();
            }
        }
    }
    assert!(
        handed_on > 0,
        "no handoff ever won: the race was not a race"
    );
}

#[tokio::test]
async fn an_attempt_with_an_unknown_effect_blocks_the_next_one_until_it_is_known() {
    let Some(world) = world().await else {
        return;
    };
    let store = &world.store;
    // The holder started something and then its lease ran out.
    let work = world.queued(3).await;
    let a = world.claim("a", 0).await.unwrap();
    let execution = Uuid::now_v7();
    store
        .start_work_attempt(
            a.fence(),
            Started {
                execution_id: Some(execution),
                team_run_id: None,
            },
        )
        .await
        .unwrap();
    store.recover_work(Some(world.org)).await.unwrap();
    let uncertain = world.get(work.id).await;
    assert_eq!(state(&uncertain), ("uncertain", None));
    assert_eq!(uncertain.attempts, 1, "the attempt happened");
    // Nobody claims it, however often recovery runs.
    for _ in 0..3 {
        assert_eq!(store.recover_work(Some(world.org)).await.unwrap(), (0, 0));
        assert!(world.claim("b", 60).await.is_none());
    }
    // The old holder comes back and reports success. Too late: it is fenced, and
    // the work stays uncertain until somebody looks.
    refused(
        store
            .end_work_attempt(a.fence(), AttemptEnd::Succeeded, None, None)
            .await,
    );
    // A cancel does not hide it either.
    let cancelled = store
        .cancel_work(
            world.org,
            work.id,
            Some("no longer needed"),
            Some("operator"),
        )
        .await
        .unwrap();
    assert_eq!(state(&cancelled), ("uncertain", None));
    assert!(cancelled.cancel_requested);
    refused(store.reopen_work(world.org, work.id, None).await);
    // Verified: nothing was changed. It was cancelled, so it ends cancelled.
    let settled = store
        .reconcile_work(
            world.org,
            work.id,
            Found::Nothing,
            "no write found",
            Some("operator"),
        )
        .await
        .unwrap();
    assert_eq!(state(&settled), ("settled", Some("cancelled")));
    let attempts = store.list_work_attempts(world.org, work.id).await.unwrap();
    assert_eq!(attempts[0].execution_id, Some(execution));
    assert_eq!(attempts[0].result.as_deref(), Some("lease_lost"));
    assert!(attempts[0].started_at.is_some());

    // The attempt itself says it does not know: the same, without a lost lease.
    let second = world.queued(2).await;
    let b = world.claim("b", 60).await.unwrap();
    assert_eq!(b.item.id, second.id);
    let ended = store
        .end_work_attempt(
            b.fence(),
            AttemptEnd::EffectUnknown,
            Some("timed out mid-write"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(state(&ended), ("uncertain", None));
    assert!(world.claim("c", 60).await.is_none());
    // Not cancelled, and nothing was changed: it is tried again.
    let again = store
        .reconcile_work(world.org, second.id, Found::Nothing, "no write found", None)
        .await
        .unwrap();
    assert_eq!(state(&again), ("queued", None));
    let c = world.claim("c", 60).await.unwrap();
    assert_eq!((c.item.id, c.item.attempts, c.attempt), (second.id, 2, 2));
    // The last attempt is uncertain too, and this time the effect is found.
    store
        .end_work_attempt(c.fence(), AttemptEnd::EffectUnknown, None, None)
        .await
        .unwrap();
    refused(
        store
            .reconcile_work(world.org, work.id, Found::Done, "settled work", None)
            .await,
    );
    let done = store
        .reconcile_work(
            world.org,
            second.id,
            Found::Done,
            "the write is there",
            None,
        )
        .await
        .unwrap();
    assert_eq!(state(&done), ("settled", Some("completed")));
    assert_eq!(
        world.history(second.id).await,
        [
            "admit>queued",
            "claim>active",
            "attempt_ended>uncertain",
            "reconciled>queued",
            "claim>active",
            "attempt_ended>uncertain",
            "reconciled>settled"
        ]
    );
}

/// What a dispatcher follows: every attempt in flight with the run it started, read
/// at once, oldest lease first. An ended attempt is not in it.
#[tokio::test]
async fn attempted_work_lists_open_attempts_with_their_runs() {
    let Some(world) = world().await else {
        return;
    };
    let store = &world.store;
    let first = world.queued(3).await;
    let a = world.claim("a", 60).await.unwrap();
    let second = world.queued(3).await;
    let b = world.claim("b", 120).await.unwrap();
    world.queued(3).await;
    let c = world.claim("c", 180).await.unwrap();
    let (execution, run) = (Uuid::now_v7(), Uuid::now_v7());
    let started = |execution_id, team_run_id| Started {
        execution_id,
        team_run_id,
    };
    store
        .start_work_attempt(a.fence(), started(Some(execution), None))
        .await
        .unwrap();
    store
        .start_work_attempt(b.fence(), started(None, Some(run)))
        .await
        .unwrap();
    store
        .end_work_attempt(c.fence(), AttemptEnd::Succeeded, None, None)
        .await
        .unwrap();
    let listed: Vec<_> = store
        .list_attempted_work(500)
        .await
        .unwrap()
        .into_iter()
        .filter(|attempted| attempted.item.org_id == world.org)
        .map(|attempted| {
            (
                attempted.item.id,
                attempted.item.generation,
                attempted.item.state,
                attempted.execution_id,
                attempted.team_run_id,
            )
        })
        .collect();
    let (first, second) = (world.get(first.id).await, world.get(second.id).await);
    assert_eq!(
        listed,
        vec![
            (
                first.id,
                first.generation,
                "active".to_string(),
                Some(execution),
                None
            ),
            (
                second.id,
                second.generation,
                "active".to_string(),
                None,
                Some(run)
            ),
        ]
    );
}

/// Team runs started for work that is settled or gone are found by the work's id. A
/// run whose work id is not one still counts as having no work, and the query does
/// not fail on it.
#[tokio::test]
async fn team_runs_whose_work_ended_are_found_by_the_work_id() {
    let Some(world) = world().await else {
        return;
    };
    let store = &world.store;
    let team = store
        .create_agent_team(world.org, "work", "", &json!({}), None)
        .await
        .unwrap();
    let active = world.queued(3).await;
    assert_eq!(world.claim("a", 60).await.unwrap().item.id, active.id);
    let settled = world.queued(3).await;
    let settled = store
        .cancel_work(world.org, settled.id, None, None)
        .await
        .unwrap();
    assert_eq!(settled.state, "settled");
    let run_for = |work_id: String| async move {
        let input = json!({"workContract": {}, "payload": {"workId": work_id}});
        let key = format!("work:{}", Uuid::now_v7());
        store
            .create_team_run_with_key(world.org, team.id, &input, None, Some(&key))
            .await
            .unwrap()
            .id
    };
    let following = run_for(active.id.to_string()).await;
    let ended = run_for(settled.id.to_string()).await;
    let gone = run_for(Uuid::now_v7().to_string()).await;
    let malformed = run_for("not-a-work-id".into()).await;
    let listed: Vec<Uuid> = store
        .team_work_runs_without_work(500)
        .await
        .unwrap()
        .into_iter()
        .filter(|run| run.org_id == world.org)
        .map(|run| run.id)
        .collect();
    assert_eq!(listed, vec![ended, gone, malformed]);
    assert!(!listed.contains(&following));
}

#[tokio::test]
async fn cancelling_retrying_and_reopening_follow_the_attempt() {
    let Some(world) = world().await else {
        return;
    };
    let store = &world.store;
    // Cancelling active work does not take it from its holder.
    let work = world.queued(3).await;
    let a = world.claim("a", 60).await.unwrap();
    let requested = store
        .cancel_work(world.org, work.id, Some("changed plans"), Some("operator"))
        .await
        .unwrap();
    assert_eq!(state(&requested), ("active", None));
    assert!(requested.cancel_requested);
    assert_eq!(
        (requested.holder.as_deref(), requested.generation),
        (Some("a"), 1)
    );
    assert_eq!(store.renew_work(&[a.fence()], 60).await.unwrap(), 1);
    // Its attempt fails in a way that would be retried. It was cancelled: it ends.
    let ended = store
        .end_work_attempt(
            a.fence(),
            AttemptEnd::Failed { retryable: true },
            Some("boom"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(state(&ended), ("settled", Some("cancelled")));
    assert!(world.claim("b", 60).await.is_none());

    // Cancelled work that its holder puts down for later does not come back.
    let parked = world.queued(3).await;
    let p = world.claim("p", 60).await.unwrap();
    assert_eq!(p.item.id, parked.id);
    store
        .cancel_work(world.org, parked.id, None, None)
        .await
        .unwrap();
    let put_down = store
        .wait_work(p.fence(), Utc::now() - Duration::seconds(1), "approval")
        .await
        .unwrap();
    assert_eq!(state(&put_down), ("settled", Some("cancelled")));
    assert_eq!(store.recover_work(Some(world.org)).await.unwrap(), (0, 0));
    assert!(world.claim("b", 60).await.is_none());

    // Work that was put down by an attempt that had already started something, and
    // is cancelled while nobody works on it: what that attempt changed is not known
    // to be nothing, so the work is uncertain and keeps its claim on the resource.
    let begun = world.queued(3).await;
    let q = world.claim("q", 60).await.unwrap();
    assert_eq!(q.item.id, begun.id);
    store
        .start_work_attempt(q.fence(), Started::default())
        .await
        .unwrap();
    store
        .wait_work(q.fence(), Utc::now() + Duration::hours(1), "approval")
        .await
        .unwrap();
    let cancelled = store
        .cancel_work(world.org, begun.id, Some("changed plans"), None)
        .await
        .unwrap();
    assert_eq!(state(&cancelled), ("uncertain", None));
    assert!(cancelled.cancel_requested);
    assert!(world.claim("b", 60).await.is_none());
    // Verified that nothing was changed: now it is cancelled.
    let settled = store
        .reconcile_work(world.org, begun.id, Found::Nothing, "no write found", None)
        .await
        .unwrap();
    assert_eq!(state(&settled), ("settled", Some("cancelled")));
    // An attempt stopped without anybody cancelling, as when a worker drains, puts
    // the work back in the queue with its attempt given back.
    let drained = world.queued(1).await;
    let r = world.claim("r", 60).await.unwrap();
    let back = store
        .end_work_attempt(r.fence(), AttemptEnd::Stopped, None, None)
        .await
        .unwrap();
    assert_eq!((back.state.as_str(), back.attempts), ("queued", 0));
    let s = world.claim("s", 60).await.unwrap();
    assert_eq!(s.item.id, drained.id);
    store
        .end_work_attempt(s.fence(), AttemptEnd::Succeeded, None, None)
        .await
        .unwrap();

    // Work nobody holds is cancelled at once; blocked work is not claimed.
    let idle = world.queued(3).await;
    let blocked = store
        .block_work(world.org, idle.id, "owner_lost")
        .await
        .unwrap();
    assert_eq!(
        (blocked.state.as_str(), blocked.reason.as_deref()),
        ("blocked", Some("owner_lost"))
    );
    assert!(world.claim("b", 60).await.is_none());
    refused(store.block_work(world.org, idle.id, "again").await);
    store.unblock_work(world.org, idle.id).await.unwrap();
    let gone = store
        .cancel_work(world.org, idle.id, None, None)
        .await
        .unwrap();
    assert_eq!(state(&gone), ("settled", Some("cancelled")));
    refused(store.cancel_work(world.org, idle.id, None, None).await);

    // Two attempts allowed. The first fails and is retried after a wait.
    let retried = world.queued(2).await;
    let first = world.claim("a", 60).await.unwrap();
    let soon = Utc::now() + Duration::hours(1);
    let waiting = store
        .end_work_attempt(
            first.fence(),
            AttemptEnd::Failed { retryable: true },
            Some("503"),
            Some(soon),
        )
        .await
        .unwrap();
    assert_eq!(state(&waiting), ("waiting", None));
    assert!(waiting.next_at.is_some() && waiting.holder.is_none());
    // Not due yet: recovery leaves it, and nobody claims it.
    assert_eq!(store.recover_work(Some(world.org)).await.unwrap(), (0, 0));
    assert!(world.claim("b", 60).await.is_none());
    sqlx::query("UPDATE work_items SET next_at = now() - interval '1 second' WHERE id = $1")
        .bind(retried.id)
        .execute(store.pool())
        .await
        .unwrap();
    // No event tells anybody: the pass over PostgreSQL finds it.
    assert_eq!(store.recover_work(Some(world.org)).await.unwrap(), (0, 1));
    let second = world.claim("b", 60).await.unwrap();
    assert_eq!((second.item.attempts, second.attempt), (2, 2));
    // The holder puts it down for a person's answer, on its last attempt. Putting
    // down is not failing: the attempt is given back, and the work is taken up again.
    let put_down = store
        .wait_work(
            second.fence(),
            Utc::now() - Duration::seconds(1),
            "approval",
        )
        .await
        .unwrap();
    assert_eq!(
        (put_down.state.as_str(), put_down.reason.as_deref()),
        ("waiting", Some("approval"))
    );
    assert_eq!(put_down.attempts, 1);
    store.recover_work(Some(world.org)).await.unwrap();
    assert_eq!(world.get(retried.id).await.state, "queued");
    let third = world.claim("c", 60).await.unwrap();
    assert_eq!((third.item.attempts, third.attempt), (2, 3));
    // Now it fails for the second time, and no attempt is left: it failed.
    let retryable = AttemptEnd::Failed { retryable: true };
    let failed = store
        .end_work_attempt(third.fence(), retryable, Some("503"), None)
        .await
        .unwrap();
    assert_eq!(state(&failed), ("settled", Some("failed")));
    assert_eq!(failed.reason.as_deref(), Some("503"));
    assert!(world.claim("d", 60).await.is_none());
    // A person reopens it: it has its attempts again.
    let reopened = store
        .reopen_work(world.org, retried.id, Some("operator"))
        .await
        .unwrap();
    assert_eq!((reopened.state.as_str(), reopened.attempts), ("queued", 0));
    assert!(reopened.outcome.is_none() && reopened.settled_at.is_none());
    let fourth = world.claim("d", 60).await.unwrap();
    assert_eq!(fourth.attempt, 4);
    let fatal = AttemptEnd::Failed { retryable: false };
    let failed = store
        .end_work_attempt(fourth.fence(), fatal, Some("400"), None)
        .await
        .unwrap();
    assert_eq!(state(&failed), ("settled", Some("failed")));
    assert_eq!(failed.reason.as_deref(), Some("400"));
    let results: Vec<_> = store
        .list_work_attempts(world.org, retried.id)
        .await
        .unwrap()
        .into_iter()
        .map(|attempt| attempt.result.unwrap())
        .collect();
    assert_eq!(results, ["failed", "put_down", "failed", "failed"]);

    // Another organization sees and touches none of it.
    let other = Uuid::now_v7();
    assert!(matches!(
        store.get_work(other, retried.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.cancel_work(other, retried.id, None, None).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(store
        .list_work_transitions(other, retried.id)
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .claim_work(Some(other), "x", 60)
        .await
        .unwrap()
        .is_none());
    let listed = store
        .list_work(world.org, None, Some("settled"), None, 50)
        .await
        .unwrap();
    assert_eq!(listed.len(), 6);
}

/// #997: who may see a piece of work is decided before the limit, so a private team's
/// queue does not push other work out of the list. The rule is `queue_record_shown` and
/// `sees` in the API's work handlers.
#[tokio::test]
async fn work_is_listed_for_who_may_see_it() {
    use orbit_store::access::ResourceAccess;
    let Some(world) = world().await else {
        return;
    };
    let (store, org) = (&world.store, world.org);
    let mut users = vec![];
    for name in ["ann", "bob"] {
        let mail = format!("{name}-{}@example.test", Uuid::now_v7());
        let role = orbit_domain::UserRole::Operator;
        users.push(store.ensure_user(org, &mail, name, role).await.unwrap().id);
    }
    let (ann, bob) = (users[0], users[1]);
    let plain = world.queued(3).await.id;
    // Newer than the plain work: records of the queues of three teams of Ann, private,
    // shown to all, and deleted.
    let mut records = vec![];
    for (name, visibility) in [("closed", "private"), ("open", "org"), ("gone", "private")] {
        let team = store
            .create_agent_team(org, name, "", &json!({}), Some(ann))
            .await
            .unwrap();
        store
            .assign_resource_owner(org, "agent_teams", team.id, ann)
            .await
            .unwrap();
        store
            .set_resource_visibility(org, "agent_teams", team.id, visibility, None)
            .await
            .unwrap();
        let item = store
            .try_enqueue_team_item(org, team.id, "acme/app#1", Some("acme/app"), &json!({}), 3)
            .await
            .unwrap()
            .unwrap();
        store.project_queue_work(item.id).await.unwrap();
        records.push(
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM work_items WHERE queue_item_id = $1")
                .bind(item.id)
                .fetch_one(store.pool())
                .await
                .unwrap(),
        );
        if name == "gone" {
            store.delete_agent_team(org, team.id).await.unwrap();
        }
    }
    let (closed, open, gone) = (records[0], records[1], records[2]);
    let listed = |user: Uuid, privileged: bool, isolation: bool, limit: i64| async move {
        let access = ResourceAccess::new(user, privileged, vec![]).with_team_isolation(isolation);
        store
            .list_work(org, Some(&access), None, None, limit)
            .await
            .unwrap()
            .into_iter()
            .map(|work| work.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(bob, false, false, 2).await, [open, plain]);
    assert_eq!(
        listed(ann, false, false, 9).await,
        [gone, open, closed, plain]
    );
    assert!(listed(bob, false, true, 9).await.is_empty());
    assert_eq!(listed(ann, false, true, 9).await, [gone, open, closed]);
    assert_eq!(
        listed(bob, true, true, 9).await,
        [gone, open, closed, plain]
    );
}

/// The migration adds tables and touches nothing that was there: queue items,
/// schedule occurrences, executions and team runs keep every row and column.
#[test]
fn the_migration_changes_no_existing_table() {
    let sql = include_str!("../migrations/0106_work_items.sql");
    let statements: Vec<&str> = sql
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect();
    let body = statements.join("\n").to_uppercase();
    for forbidden in [
        "ALTER TABLE",
        "DROP ",
        "DELETE FROM",
        "TRUNCATE",
        "INSERT INTO",
    ] {
        assert!(!body.contains(forbidden), "{forbidden}");
    }
    // Its indexes and triggers are on its own tables.
    for line in body
        .lines()
        .filter(|line| line.contains(" ON ") && !line.contains("ON DELETE CASCADE"))
    {
        assert!(
            line.contains("ON WORK_ITEMS")
                || line.contains("ON WORK_ATTEMPTS")
                || line.contains("ON WORK_TRANSITIONS"),
            "{line}"
        );
    }
}

#[tokio::test]
async fn a_request_is_kept_with_its_digest_and_never_beside_a_responsibility() {
    let Some(world) = world().await else {
        return;
    };
    let asker = Uuid::now_v7();
    let source = SourceRef::Manual {
        requested_by: asker,
    };
    let subject = SubjectRef::None {};
    let parts = (
        WorkKey::of(world.org, &source, &subject, Some("ask-1")).unwrap(),
        serde_json::to_value(&source).unwrap(),
        serde_json::to_value(&subject).unwrap(),
    );
    let request = serde_json::json!({ "name": "Asked", "attempts": 2 });
    let mut asked = new(&parts, 2);
    asked.request = Some((&request, "sha256:abc"));
    let Admitted::Stored(item) = world.store.admit_work(&asked).await.unwrap() else {
        panic!("not stored");
    };
    assert_eq!(item.request, Some(request.clone()));
    assert_eq!(item.request_digest.as_deref(), Some("sha256:abc"));
    // Read back as it was written, and asked again it is the same work.
    let read = world.store.get_work(world.org, item.id).await.unwrap();
    assert_eq!(read.request, Some(request.clone()));
    assert!(matches!(
        world.store.admit_work(&asked).await.unwrap(),
        Admitted::Duplicate(same) if same.id == item.id
    ));
    // Work admitted without a request has neither column.
    let plain = world.queued(1).await;
    assert_eq!((plain.request, plain.request_digest), (None, None));

    // The database refuses a request without its digest, a digest without a
    // request, and a request beside a responsibility.
    for statement in [
        "UPDATE work_items SET request_digest = NULL WHERE id = $1",
        "UPDATE work_items SET request = NULL WHERE id = $1",
        "UPDATE work_items SET responsibility_id = gen_random_uuid(), responsibility_version = 1 WHERE id = $1",
    ] {
        let refused = sqlx::query(statement)
            .bind(item.id)
            .execute(world.store.pool())
            .await;
        assert!(refused.is_err(), "{statement}");
    }
}
