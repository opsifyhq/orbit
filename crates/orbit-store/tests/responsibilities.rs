//! Store side of owned responsibilities (#738, ADR 0025): versions that are never
//! changed, the version an occurrence freezes, missed times, daylight-saving
//! boundaries, and a retired duty that nothing restarts. Skipped unless
//! `ORBIT_TEST_DATABASE_URL` is set.
//!
//! `claim_due_responsibilities` claims for every organization of the database, so another
//! test may claim a schedule of this file first. The assertions therefore read the
//! occurrences that exist, never what one call returned.

use std::sync::Arc;

use base64::Engine;
use chrono::{DateTime, Duration, DurationRound, TimeZone, Utc};
use orbit_domain::{
    AgentDefinition, AgentMetadata, AgentSpec, AutonomySpec, ExecutionMode, HarnessKind,
    HarnessSpec, Instructions, MemorySpec, ModelSpec, ResourceLimits, UserRole,
};
use orbit_security::SecretCipher;
use orbit_store::responsibilities::{
    NewResponsibilityVersion, PendingOccurrence, ResponsibilityChange, MAX_MISSED_TICKS,
};
use orbit_store::triggers::schedule_next_run;
use orbit_store::{Responsibility, ResponsibilityOccurrence, Store, StoreError};
use serde_json::{json, Value};
use uuid::Uuid;

async fn test_store() -> Option<Store> {
    let url = orbit_store::test_database_url()?;
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let cipher = Arc::new(SecretCipher::from_base64_key(&key).unwrap());
    let store = Store::connect(&url, 12)
        .await
        .expect("connect")
        .with_cipher(cipher);
    store.migrate().await.expect("migrate");
    Some(store)
}

struct World {
    store: Store,
    org: Uuid,
    user: Uuid,
    agent: Uuid,
}

async fn world() -> Option<World> {
    let store = test_store().await?;
    let org = store
        .create_organization(
            &format!("duty-{}", Uuid::now_v7()),
            "Duties",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    let user = store
        .ensure_user(org.id, "owner@duty.test", "Owner", UserRole::Owner)
        .await
        .unwrap();
    let definition = AgentDefinition {
        api_version: orbit_domain::AGENT_API_VERSION.into(),
        kind: orbit_domain::AGENT_KIND.into(),
        metadata: AgentMetadata {
            name: "Duty Agent".into(),
            description: "acts for a responsibility".into(),
            labels: Default::default(),
        },
        spec: AgentSpec {
            harness: Some(HarnessSpec {
                kind: HarnessKind::Mock,
                execution_mode: ExecutionMode::OnDemand,
                placement: orbit_domain::PlacementTarget::Auto,
                config: json!({}),
            }),
            harness_config: Default::default(),
            model: ModelSpec::default(),
            instructions: Instructions {
                system: "You are a test agent.".into(),
                constraints: vec![],
            },
            connectors: vec![],
            skills: vec![],
            required_tools: vec![],
            triggers: vec![],
            autonomy: AutonomySpec {
                level: 2,
                approval_mode: Default::default(),
                max_executions_per_hour: Some(10),
            },
            resources: ResourceLimits::default(),
            memory: MemorySpec::default(),
            run_defaults: Default::default(),
        },
    };
    let (agent, _) = store
        .create_agent(org.id, Some(user.id), &definition)
        .await
        .unwrap();
    Some(World {
        store,
        org: org.id,
        user: user.id,
        agent: agent.id,
    })
}

/// What the API would have validated. The store reads the actor, the connections and
/// how it occurs; the rest is carried.
fn spec(world: &World, note: &str, occurs: Value) -> Value {
    json!({
        "contract": 1,
        "actor": { "kind": "agent", "id": world.agent },
        "connections": [],
        "occurs": occurs,
        "note": note,
    })
}

fn cadence(cron: &str, timezone: Option<&str>) -> Value {
    json!({ "by": "cadence", "cron": cron, "timezone": timezone })
}

impl World {
    async fn create(&self, name: &str, cron: &str, timezone: Option<&str>) -> Responsibility {
        let spec = spec(self, "first", cadence(cron, timezone));
        self.store
            .create_responsibility(
                self.org,
                Some(self.user),
                &NewResponsibilityVersion {
                    name,
                    owner_user_id: self.user,
                    agent_id: Some(self.agent),
                    agent_team_id: None,
                    cadence: Some((cron, timezone)),
                    spec: &spec,
                    digest: "digest-1",
                },
            )
            .await
            .unwrap()
    }

    async fn edit(
        &self,
        duty: &Responsibility,
        expected: i32,
        note: &str,
        cron: Option<&str>,
    ) -> Result<Responsibility, StoreError> {
        let occurs = match cron {
            Some(cron) => cadence(cron, None),
            None => json!({ "by": "source", "source": Uuid::now_v7() }),
        };
        let spec = spec(self, note, occurs);
        self.store
            .add_responsibility_version(
                self.org,
                duty.id,
                expected,
                Some(self.user),
                &NewResponsibilityVersion {
                    name: &duty.name,
                    owner_user_id: self.user,
                    agent_id: Some(self.agent),
                    agent_team_id: None,
                    cadence: cron.map(|cron| (cron, None)),
                    spec: &spec,
                    digest: note,
                },
            )
            .await
    }

    /// Make the schedule due at `at`, as if the scheduler had not run since.
    async fn due_at(&self, duty: &Responsibility, at: DateTime<Utc>) {
        let moved =
            sqlx::query("UPDATE responsibilities SET next_occurrence_at = $2 WHERE id = $1")
                .bind(duty.id)
                .bind(at)
                .execute(self.store.pool())
                .await
                .unwrap();
        assert_eq!(moved.rows_affected(), 1);
    }

    /// Claim until no schedule of this organization's active responsibilities is
    /// due. One call is not enough: a claim in another test of this binary may hold
    /// the lock on a schedule of this one for a moment, and a claim skips a locked
    /// schedule, as the scheduler does until its next tick.
    async fn claim(&self) {
        for _ in 0..500 {
            self.store.claim_due_responsibilities(1000).await.unwrap();
            let due: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM responsibilities \
                 WHERE org_id = $1 AND next_occurrence_at <= now()",
            )
            .bind(self.org)
            .fetch_one(self.store.pool())
            .await
            .unwrap();
            if due == 0 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("a due schedule was never claimed");
    }

    /// The waiting occurrence, once the transaction that held it is gone. Dropping a
    /// transaction only queues its rollback, so the row can stay locked for a moment,
    /// and a claim skips a locked row, as the dispatcher does until its next tick.
    async fn released_occurrence(&self) -> PendingOccurrence {
        for _ in 0..500 {
            let pending = self
                .store
                .next_pending_occurrence(Some(self.org))
                .await
                .unwrap();
            if let Some(pending) = pending {
                return pending;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the occurrence was never released");
    }

    /// Oldest first.
    async fn occurrences(&self, duty: &Responsibility) -> Vec<ResponsibilityOccurrence> {
        let mut all = self
            .store
            .list_responsibility_occurrences(self.org, duty.id, 500)
            .await
            .unwrap();
        all.reverse();
        all
    }

    /// Whether it runs on a cadence now, and when it is next due.
    async fn schedule(&self, duty: &Responsibility) -> (bool, Option<DateTime<Utc>>) {
        sqlx::query_as(
            "SELECT state = 'active' AND cadence IS NOT NULL, next_occurrence_at \
             FROM responsibilities WHERE id = $1",
        )
        .bind(duty.id)
        .fetch_one(self.store.pool())
        .await
        .unwrap()
    }

    async fn change(&self, duty: &Responsibility, change: ResponsibilityChange) -> (String, u64) {
        let (updated, ended) = self
            .store
            .change_responsibility(self.org, duty.id, change)
            .await
            .unwrap();
        (updated.state, ended)
    }
}

/// An instant shortly before now with no full hour between it and now, and none
/// coming in the next seconds. The hourly cadences here would otherwise have a real
/// occurrence beside the one a test made due, recorded as missed (seen on main at
/// a460899f, in the API's test of the same shape, at 07:00:00).
///
/// A test claims within a moment of calling this. When the hour is about to turn,
/// this waits it out first, so that the claim cannot fall on the other side of it.
fn a_moment_ago() -> DateTime<Utc> {
    const MARGIN: i64 = 5;
    let turns_in = |now: DateTime<Utc>| {
        now.duration_trunc(Duration::hours(1)).unwrap() + Duration::hours(1) - now
    };
    let left = turns_in(Utc::now());
    if left < Duration::seconds(MARGIN) {
        std::thread::sleep((left + Duration::milliseconds(50)).to_std().unwrap());
    }
    let now = Utc::now();
    let hour = now.duration_trunc(Duration::hours(1)).unwrap();
    let ago = now - Duration::seconds(30);
    let at = if ago < hour {
        hour + (now - hour) / 2
    } else {
        ago
    };
    at.duration_trunc(Duration::microseconds(1)).unwrap()
}

fn conflict(result: Result<impl std::fmt::Debug, StoreError>) -> String {
    match result {
        Err(StoreError::Conflict(message)) => message,
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[tokio::test]
async fn an_occurrence_keeps_the_version_it_froze_through_edits_and_a_restart() {
    let Some(world) = world().await else {
        return;
    };
    let duty = world.create("Hourly check", "0 * * * *", None).await;
    assert_eq!((duty.state.as_str(), duty.current_version), ("active", 1));
    assert!(duty.next_occurrence_at.is_some_and(|at| at > Utc::now()));

    let first = a_moment_ago();
    world.due_at(&duty, first).await;
    world.claim().await;
    let occurrences = world.occurrences(&duty).await;
    assert_eq!(occurrences.len(), 1);
    assert_eq!(
        (occurrences[0].version, occurrences[0].scheduled_at),
        (1, first)
    );
    assert_eq!(occurrences[0].outcome, None, "it waits");

    // An edit after the claim: the occurrence keeps version 1, and version 1 is
    // still what it was.
    let edited = world
        .edit(&duty, 1, "second", Some("0 * * * *"))
        .await
        .unwrap();
    assert_eq!(edited.current_version, 2);
    assert_eq!(world.occurrences(&duty).await[0].version, 1);
    let original = world
        .store
        .get_responsibility_version(world.org, duty.id, 1)
        .await
        .unwrap();
    assert_eq!(
        (original.spec["note"].as_str(), original.digest.as_str()),
        (Some("first"), "digest-1")
    );
    let versions = world
        .store
        .list_responsibility_versions(world.org, duty.id)
        .await
        .unwrap();
    assert_eq!(
        versions.iter().map(|v| v.version).collect::<Vec<_>>(),
        [2, 1]
    );

    // The process stops with the occurrence in hand: its lock is gone with the
    // connection, and the next process finds the same occurrence and version.
    let pending = world
        .store
        .next_pending_occurrence(Some(world.org))
        .await
        .unwrap()
        .expect("the occurrence waits");
    assert_eq!((pending.responsibility_id, pending.version), (duty.id, 1));
    assert_eq!(pending.scheduled_at, first);
    drop(pending);
    let again = world.released_occurrence().await;
    assert_eq!((again.responsibility_id, again.version), (duty.id, 1));
    world
        .store
        .finish_occurrence(again, "work_contracts_not_run", &[])
        .await
        .unwrap();
    let ended = &world.occurrences(&duty).await[0];
    assert_eq!(
        (
            ended.outcome.as_deref(),
            ended.reason.as_deref(),
            ended.version
        ),
        (Some("skipped"), Some("work_contracts_not_run"), 1)
    );
    assert!(world
        .store
        .next_pending_occurrence(Some(world.org))
        .await
        .unwrap()
        .is_none());

    // The next occurrence freezes the version that is current now.
    let second = a_moment_ago();
    world.due_at(&duty, second).await;
    world.claim().await;
    let occurrences = world.occurrences(&duty).await;
    assert_eq!(occurrences.len(), 2);
    assert_eq!(
        (occurrences[1].version, occurrences[1].scheduled_at),
        (2, second)
    );

    // A version is history: no statement rewrites it.
    let rewritten = sqlx::query(
        "UPDATE responsibility_versions SET spec = '{}'::jsonb WHERE responsibility_id = $1",
    )
    .bind(duty.id)
    .execute(world.store.pool())
    .await;
    assert!(rewritten.is_err(), "a version was rewritten");
    let lowered = sqlx::query("UPDATE responsibilities SET current_version = 1 WHERE id = $1")
        .bind(duty.id)
        .execute(world.store.pool())
        .await;
    assert!(lowered.is_err(), "the current version went back");
    // An occurrence names a version that exists.
    let half = sqlx::query(
        "UPDATE responsibility_occurrences SET version = 99 WHERE responsibility_id = $1",
    )
    .bind(duty.id)
    .execute(world.store.pool())
    .await;
    assert!(half.is_err());
}

#[tokio::test]
async fn edits_at_once_write_one_version_and_a_claim_never_sees_half_an_edit() {
    let Some(world) = world().await else {
        return;
    };
    let duty = world.create("Edited at once", "0 * * * *", None).await;

    // Eight editors that all read version 1.
    let edits = (0..8).map(|n| {
        let (world, duty) = (&world, &duty);
        async move {
            world
                .edit(duty, 1, &format!("editor-{n}"), Some("0 * * * *"))
                .await
        }
    });
    let results = futures::future::join_all(edits).await;
    let won: Vec<_> = results.iter().filter(|result| result.is_ok()).collect();
    assert_eq!(won.len(), 1, "{results:?}");
    for lost in results.iter().filter(|result| result.is_err()) {
        let Err(StoreError::Conflict(message)) = lost else {
            panic!("{lost:?}");
        };
        assert!(message.contains("no longer current"), "{message}");
    }
    let versions = world
        .store
        .list_responsibility_versions(world.org, duty.id)
        .await
        .unwrap();
    assert_eq!(
        versions.iter().map(|v| v.version).collect::<Vec<_>>(),
        [2, 1]
    );

    // A claim and an edit at the same moment, twelve times. The occurrence names the
    // version before the edit or the one after it, and that version exists.
    let mut claim_first = 0;
    for round in 0..12 {
        // Version 2 is current before the first round.
        let current = 2 + round as i32;
        // A new instant each round, and never one before the hour last turned.
        let at = a_moment_ago() + Duration::microseconds(round);
        world.due_at(&duty, at).await;
        let note = format!("round-{round}");
        // Whichever is polled first sends its statement first; both orders are tried.
        let edit = world.edit(&duty, current, &note, Some("0 * * * *"));
        let claim = world.store.claim_due_responsibilities(1000);
        let edited = if round % 2 == 0 {
            tokio::join!(edit, claim).0
        } else {
            tokio::join!(claim, edit).1
        };
        assert_eq!(edited.unwrap().current_version, current + 1);
        // The edit left the cadence alone, so the due time is still claimed: by the
        // claim above, or by this one.
        world.claim().await;
        let frozen: Vec<i32> = world
            .occurrences(&duty)
            .await
            .into_iter()
            .filter(|occurrence| occurrence.scheduled_at == at)
            .map(|occurrence| occurrence.version)
            .collect();
        assert_eq!(frozen.len(), 1, "round {round}: {frozen:?}");
        let version = frozen[0];
        assert!(
            version == current || version == current + 1,
            "{version} in round {round}"
        );
        world
            .store
            .get_responsibility_version(world.org, duty.id, version)
            .await
            .expect("the frozen version exists");
        claim_first += usize::from(version == current);
    }
    // Which side wins a round is not decided here; what happened is printed.
    eprintln!("the claim came before the edit in {claim_first} of 12 rounds");
}

#[tokio::test]
async fn times_that_were_missed_are_recorded_and_none_is_run_late() {
    let Some(world) = world().await else {
        return;
    };
    let cron = "*/5 * * * *";
    let duty = world.create("Every five minutes", cron, None).await;
    let config = json!({ "cron": cron, "timezone": null });
    // The scheduler was away for a little over an hour.
    let due = schedule_next_run(&config, Utc::now() - Duration::minutes(67)).unwrap();
    world.due_at(&duty, due).await;
    let before = Utc::now();
    world.claim().await;
    let after = Utc::now();

    let occurrences = world.occurrences(&duty).await;
    // The first one waits; every later one is recorded as missed.
    assert_eq!(
        (
            occurrences[0].scheduled_at,
            occurrences[0].outcome.as_deref()
        ),
        (due, None)
    );
    let missed = &occurrences[1..];
    assert!((12..=13).contains(&missed.len()), "{}", missed.len());
    let mut expected = due;
    for occurrence in missed {
        expected += Duration::minutes(5);
        assert_eq!(occurrence.scheduled_at, expected);
        assert_eq!(
            (
                occurrence.outcome.as_deref(),
                occurrence.reason.as_deref(),
                occurrence.version
            ),
            (Some("skipped"), Some("missed_tick"), 1)
        );
        assert!(occurrence.finished_at.is_some());
    }
    assert!(expected <= after && expected + Duration::minutes(5) > before);
    let (enabled, next) = world.schedule(&duty).await;
    assert!(enabled && next.is_some_and(|next| next > before));
    // Claiming again makes nothing up.
    world.claim().await;
    assert_eq!(world.occurrences(&duty).await.len(), occurrences.len());
    // Only one is ever handed to the dispatcher.
    let pending = world
        .store
        .next_pending_occurrence(Some(world.org))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.scheduled_at, due);
    drop(pending);

    // Far behind: the oldest hundred are recorded, the rest are not made up.
    let far = world.create("Daily, long away", "0 6 * * *", None).await;
    let config = json!({ "cron": "0 6 * * *", "timezone": null });
    let due = schedule_next_run(&config, Utc::now() - Duration::days(300)).unwrap();
    world.due_at(&far, due).await;
    world.claim().await;
    let occurrences = world.occurrences(&far).await;
    assert_eq!(occurrences.len(), 1 + MAX_MISSED_TICKS);
    assert_eq!(
        occurrences.last().unwrap().scheduled_at,
        due + Duration::days(MAX_MISSED_TICKS as i64)
    );
    assert!(world
        .schedule(&far)
        .await
        .1
        .is_some_and(|next| next > Utc::now()));
}

#[tokio::test]
async fn a_daily_time_occurs_once_on_both_daylight_saving_days() {
    let Some(world) = world().await else {
        return;
    };
    let utc =
        |m: u32, d: u32, h: u32, min: u32| Utc.with_ymd_and_hms(2026, m, d, h, min, 0).unwrap();
    let amsterdam: chrono_tz::Tz = "Europe/Amsterdam".parse().unwrap();
    // 02:30 in Amsterdam, every day.
    for (name, from, expected) in [
        (
            // 29 March 2026: 02:00 to 03:00 does not exist. It occurs at 03:00.
            "Spring forward",
            utc(3, 27, 1, 30),
            [
                utc(3, 27, 1, 30),
                utc(3, 28, 1, 30),
                utc(3, 29, 1, 0),
                utc(3, 30, 0, 30),
            ],
        ),
        (
            // 25 October 2026: 02:30 happens twice. It occurs at the first one.
            "Fall back",
            utc(10, 23, 0, 30),
            [
                utc(10, 23, 0, 30),
                utc(10, 24, 0, 30),
                utc(10, 25, 0, 30),
                utc(10, 26, 1, 30),
            ],
        ),
    ] {
        let duty = world
            .create(name, "30 2 * * *", Some("Europe/Amsterdam"))
            .await;
        world.due_at(&duty, from).await;
        world.claim().await;
        let occurrences = world.occurrences(&duty).await;
        let instants: Vec<DateTime<Utc>> = occurrences
            .iter()
            .map(|occurrence| occurrence.scheduled_at)
            .collect();
        assert_eq!(instants[..4], expected, "{name}");
        // One occurrence for every calendar day in Amsterdam, none twice.
        let days: Vec<chrono::NaiveDate> = instants
            .iter()
            .map(|at| at.with_timezone(&amsterdam).date_naive())
            .collect();
        for pair in days.windows(2) {
            assert_eq!(pair[1] - pair[0], Duration::days(1), "{name}: {days:?}");
        }
    }
}

#[tokio::test]
async fn nothing_restarts_a_paused_or_retired_responsibility() {
    let Some(world) = world().await else {
        return;
    };
    let duty = world
        .create("Stops and stays stopped", "0 * * * *", None)
        .await;
    assert_eq!(
        conflict(
            world
                .store
                .create_responsibility(
                    world.org,
                    None,
                    &NewResponsibilityVersion {
                        name: "stops AND stays stopped",
                        owner_user_id: world.user,
                        agent_id: Some(world.agent),
                        agent_team_id: None,
                        cadence: None,
                        spec: &json!({}),
                        digest: "d",
                    },
                )
                .await
        ),
        "a responsibility with this name already exists"
    );
    // An edit cannot take the name of another one either.
    let other = world.create("Another name", "0 * * * *", None).await;
    let renamed = world
        .store
        .add_responsibility_version(
            world.org,
            other.id,
            1,
            None,
            &NewResponsibilityVersion {
                name: "Stops and stays stopped",
                owner_user_id: world.user,
                agent_id: Some(world.agent),
                agent_team_id: None,
                cadence: None,
                spec: &json!({}),
                digest: "d",
            },
        )
        .await;
    assert_eq!(
        conflict(renamed),
        "a responsibility with this name already exists"
    );
    let kept = world
        .store
        .get_responsibility(world.org, other.id)
        .await
        .unwrap();
    assert_eq!(
        kept.current_version, 1,
        "the refused edit left a version behind"
    );
    world.change(&other, ResponsibilityChange::Retire).await;
    world.due_at(&duty, a_moment_ago()).await;
    world.claim().await;
    assert_eq!(world.occurrences(&duty).await.len(), 1);

    // Pause: what waits is ended, and the schedule stops.
    assert_eq!(
        world.change(&duty, ResponsibilityChange::Pause).await,
        ("paused".into(), 1)
    );
    let waiting = &world.occurrences(&duty).await[0];
    assert_eq!(
        (waiting.outcome.as_deref(), waiting.reason.as_deref()),
        (Some("skipped"), Some("responsibility_paused"))
    );
    assert_eq!(world.schedule(&duty).await, (false, None));
    let paused = world
        .store
        .get_responsibility(world.org, duty.id)
        .await
        .unwrap();
    assert_eq!(paused.next_occurrence_at, None);
    assert_eq!(
        world.change(&duty, ResponsibilityChange::Pause).await,
        ("paused".into(), 0)
    );

    // Nothing makes it due while it is not active: the database refuses the
    // statement, whoever writes it, and a claim finds nothing.
    let force = || async {
        for statement in [
            "UPDATE responsibilities SET next_occurrence_at = now() - interval '1 minute' WHERE id = $1",
            "UPDATE responsibilities SET next_occurrence_at = now() + interval '1 hour' WHERE id = $1",
        ] {
            let forced = sqlx::query(statement)
                .bind(duty.id)
                .execute(world.store.pool())
                .await;
            assert!(forced.is_err(), "{statement}");
        }
        world.claim().await;
        world.occurrences(&duty).await.len()
    };
    assert_eq!(force().await, 1, "a paused responsibility occurred");

    // Resume starts from now: the time it was paused is not made up.
    world.change(&duty, ResponsibilityChange::Pause).await;
    assert_eq!(
        world.change(&duty, ResponsibilityChange::Resume).await,
        ("active".into(), 0)
    );
    let (enabled, next) = world.schedule(&duty).await;
    assert!(enabled && next.is_some_and(|next| next > Utc::now()));
    world.claim().await;
    assert_eq!(world.occurrences(&duty).await.len(), 1);
    assert_eq!(
        world.change(&duty, ResponsibilityChange::Resume).await,
        ("active".into(), 0)
    );

    // Retire, with an occurrence waiting.
    world.due_at(&duty, a_moment_ago()).await;
    world.claim().await;
    assert_eq!(
        world.change(&duty, ResponsibilityChange::Retire).await,
        ("retired".into(), 1)
    );
    let retired = world
        .store
        .get_responsibility(world.org, duty.id)
        .await
        .unwrap();
    assert!(retired.retired_at.is_some() && retired.next_occurrence_at.is_none());
    assert_eq!(
        world.occurrences(&duty).await[1].reason.as_deref(),
        Some("responsibility_retired")
    );
    for change in [ResponsibilityChange::Resume, ResponsibilityChange::Pause] {
        let refused = world
            .store
            .change_responsibility(world.org, duty.id, change)
            .await;
        assert!(conflict(refused).contains("retired"));
    }
    assert!(conflict(world.edit(&duty, 1, "after", Some("0 * * * *")).await).contains("retired"));
    assert_eq!(
        world.change(&duty, ResponsibilityChange::Retire).await,
        ("retired".into(), 0)
    );
    assert_eq!(force().await, 2, "a retired responsibility occurred");
    // The database refuses what no code path should try.
    for statement in [
        "UPDATE responsibilities SET state = 'active', retired_at = NULL WHERE id = $1",
        "UPDATE responsibilities SET state = 'paused', retired_at = NULL WHERE id = $1",
        "UPDATE responsibilities SET retired_at = NULL WHERE id = $1",
    ] {
        let restarted = sqlx::query(statement)
            .bind(duty.id)
            .execute(world.store.pool())
            .await;
        assert!(restarted.is_err(), "{statement}");
    }
    assert_eq!(force().await, 2);
    // Its name is free again, and its history stays.
    let successor = world
        .create("Stops and stays stopped", "0 * * * *", None)
        .await;
    assert_ne!(successor.id, duty.id);
    let all = world.store.list_responsibilities(world.org).await.unwrap();
    assert_eq!(
        all.iter()
            .map(|duty| duty.state.as_str())
            .collect::<Vec<_>>(),
        ["active", "retired", "retired"]
    );
}

#[tokio::test]
async fn an_edit_moves_the_schedule_and_a_duty_keeps_its_actor_from_being_deleted() {
    let Some(world) = world().await else {
        return;
    };
    let duty = world.create("Changes its cadence", "0 * * * *", None).await;
    let first = world.schedule(&duty).await.1.unwrap();

    // Another cadence: the next time follows the new one, from now.
    world
        .edit(&duty, 1, "daily", Some("0 6 * * *"))
        .await
        .unwrap();
    let next = world.schedule(&duty).await.1.unwrap();
    assert_eq!(
        next,
        schedule_next_run(&json!({ "cron": "0 6 * * *" }), Utc::now()).unwrap()
    );
    assert!(next >= first);
    // No cadence any more: the schedule stops and resuming does not start it.
    let by_source = world.edit(&duty, 2, "by a source", None).await.unwrap();
    assert_eq!(by_source.next_occurrence_at, None);
    assert_eq!(world.schedule(&duty).await, (false, None));
    world.change(&duty, ResponsibilityChange::Pause).await;
    world.change(&duty, ResponsibilityChange::Resume).await;
    assert_eq!(world.schedule(&duty).await, (false, None));
    // A cadence again while paused: stored, not running until resumed.
    world.change(&duty, ResponsibilityChange::Pause).await;
    world
        .edit(&duty, 3, "hourly again", Some("0 * * * *"))
        .await
        .unwrap();
    assert_eq!(world.schedule(&duty).await, (false, None));
    world.change(&duty, ResponsibilityChange::Resume).await;
    assert!(world
        .schedule(&duty)
        .await
        .1
        .is_some_and(|next| next > Utc::now()));

    // The agent that acts cannot be deleted from under an active or paused duty.
    for change in [None, Some(ResponsibilityChange::Pause)] {
        if let Some(change) = change {
            world.change(&duty, change).await;
        }
        match world.store.delete_agent(world.org, world.agent).await {
            Err(StoreError::InUse { used_by, .. }) => {
                assert_eq!(used_by, ["responsibility Changes its cadence"])
            }
            other => panic!("{other:?}"),
        }
    }
    // A team that acts is protected the same way.
    let team = world
        .store
        .create_agent_team(world.org, "Duty Team", "", &json!({}), Some(world.user))
        .await
        .unwrap();
    let team_spec = json!({ "actor": { "kind": "team", "id": team.id }, "connections": [],
        "occurs": cadence("0 * * * *", None) });
    let by_team = world
        .store
        .create_responsibility(
            world.org,
            Some(world.user),
            &NewResponsibilityVersion {
                name: "Acts through a team",
                owner_user_id: world.user,
                agent_id: None,
                agent_team_id: Some(team.id),
                cadence: Some(("0 * * * *", None)),
                spec: &team_spec,
                digest: "team",
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        world.store.delete_agent_team(world.org, team.id).await,
        Err(StoreError::InUse { .. })
    ));
    world.change(&by_team, ResponsibilityChange::Retire).await;
    world
        .store
        .delete_agent_team(world.org, team.id)
        .await
        .unwrap();

    // Retired: the agent can go. The versions and occurrences of the duty stay.
    world.change(&duty, ResponsibilityChange::Resume).await;
    world.due_at(&duty, a_moment_ago()).await;
    world.claim().await;
    world.change(&duty, ResponsibilityChange::Retire).await;
    world
        .store
        .delete_agent(world.org, world.agent)
        .await
        .unwrap();
    let after = world
        .store
        .get_responsibility(world.org, duty.id)
        .await
        .unwrap();
    assert_eq!(
        (after.state.as_str(), after.current_version),
        ("retired", 4)
    );
    assert_eq!(
        world
            .store
            .list_responsibility_versions(world.org, duty.id)
            .await
            .unwrap()
            .len(),
        4
    );
    let occurrences = world.occurrences(&duty).await;
    assert_eq!(occurrences.len(), 1);
    assert_eq!(
        occurrences[0].reason.as_deref(),
        Some("responsibility_retired")
    );
    // Another organization sees none of it.
    let other = Uuid::now_v7();
    assert!(matches!(
        world.store.get_responsibility(other, duty.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(world
        .store
        .list_responsibility_occurrences(other, duty.id, 10)
        .await
        .unwrap()
        .is_empty());
}

/// The dispatcher reads the state without a lock and then finishes the occurrence it
/// holds. A pause that commits in between passes over the held occurrence, so the
/// finish must see the pause and admit nothing.
#[tokio::test]
async fn a_pause_after_the_dispatcher_decided_admits_no_work() {
    use orbit_contracts::work::WorkKey;
    use orbit_contracts::work_contract::{SourceRef, SubjectRef};
    let Some(world) = world().await else {
        return;
    };
    let duty = world.create("Paused mid-dispatch", "0 * * * *", None).await;
    let at = a_moment_ago();
    world.due_at(&duty, at).await;
    world.claim().await;
    let pending = world
        .store
        .next_pending_occurrence(Some(world.org))
        .await
        .unwrap()
        .expect("the occurrence waits");
    // The dispatcher has read `active` and decided to start work. The pause commits.
    assert_eq!(
        world.change(&duty, ResponsibilityChange::Pause).await,
        ("paused".into(), 0),
        "the held occurrence is left to the dispatcher"
    );
    let source = SourceRef::Cadence {
        responsibility: duty.id,
        occurrence: at.to_rfc3339(),
    };
    let subject = SubjectRef::None {};
    let work = orbit_store::responsibilities::OccurrenceWork {
        key: WorkKey::of(world.org, &source, &subject, None).unwrap(),
        source_ref: serde_json::to_value(&source).unwrap(),
        subject: serde_json::to_value(&subject).unwrap(),
        title: duty.name.clone(),
        owner_user_id: world.user,
        attempts: Some(1),
    };
    let finished = world
        .store
        .finish_occurrence(pending, "work_contracts_not_run", &[work])
        .await
        .unwrap();
    assert_eq!(finished.stopped, Some("responsibility_paused"));
    assert!(finished.work_ids.is_empty());
    let ended = &world.occurrences(&duty).await[0];
    assert_eq!(
        (ended.outcome.as_deref(), ended.reason.as_deref()),
        (Some("skipped"), Some("responsibility_paused"))
    );
    let admitted: i64 =
        sqlx::query_scalar("SELECT count(*) FROM work_items WHERE responsibility_id = $1")
            .bind(duty.id)
            .fetch_one(world.store.pool())
            .await
            .unwrap();
    assert_eq!(admitted, 0);
}

/// The Connectors list's "Used by" reads the same sources as the delete check, which
/// refuses while a responsibility that is not retired names the connection.
#[tokio::test]
async fn connection_usage_lists_the_responsibilities_that_name_it() {
    let Some(world) = world().await else {
        return;
    };
    let manifest = orbit_contracts::ConnectorManifest {
        slug: format!("duty-connector-{}", Uuid::now_v7()),
        name: "Duty".into(),
        version: "0.1.0".into(),
        description: String::new(),
        auth: vec![],
        webhooks: false,
        capabilities: vec![],
        config_schema: json!({}),
        docs_url: None,
        builtin: false,
    };
    let connector = world
        .store
        .upsert_connector_manifest(&manifest)
        .await
        .unwrap();
    let connection = world
        .store
        .create_connection(
            world.org,
            connector.id,
            "Duty source",
            &json!({}),
            &[],
            None,
            Some(world.user),
        )
        .await
        .unwrap();
    let mut spec = spec(&world, "first", cadence("0 * * * *", None));
    spec["connections"] = json!([connection.id]);
    let duty = world
        .store
        .create_responsibility(
            world.org,
            Some(world.user),
            &NewResponsibilityVersion {
                name: "Watches the source",
                owner_user_id: world.user,
                agent_id: Some(world.agent),
                agent_team_id: None,
                cadence: Some(("0 * * * *", None)),
                spec: &spec,
                digest: "digest-1",
            },
        )
        .await
        .unwrap();
    let users = |rows: Vec<orbit_store::ConnectionUsageRow>| {
        rows.into_iter()
            .filter(|row| row.connection_id == connection.id)
            .map(|row| (row.kind, row.id, row.name, row.owner_user_id))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        users(world.store.connection_usage(world.org).await.unwrap()),
        [(
            "responsibility".to_string(),
            duty.id,
            duty.name.clone(),
            Some(world.user)
        )]
    );
    assert!(matches!(
        world
            .store
            .delete_connection(world.org, connection.id)
            .await,
        Err(StoreError::InUse { .. })
    ));

    // Retired, it no longer counts, here or in the delete check.
    world.change(&duty, ResponsibilityChange::Retire).await;
    assert!(users(world.store.connection_usage(world.org).await.unwrap()).is_empty());
    world
        .store
        .delete_connection(world.org, connection.id)
        .await
        .unwrap();
}
