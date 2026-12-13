//! Proof of concept for ADR 0022 (#556): continuous observation without idle model
//! calls. Not production code and not a schema proposal: the tables live in a schema
//! of their own that no migration creates, and nothing in ORBIT reads them.
//!
//! One scripted world of resources is observed in three ways (scheduled reads, push
//! intake, a resumable watch) through one admission statement in PostgreSQL. The test
//! asserts what the ADR claims and prints the numbers its table quotes:
//!
//! ```text
//! ORBIT_TEST_DATABASE_URL=... cargo test -p orbit-store --test observation_poc -- --nocapture
//! ```
//!
//! "A model call" here is a row in `work`: the only thing a dispatcher would turn
//! into an execution. Everything before it is SQL and plain code.

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use sqlx::PgPool;
use uuid::Uuid;

const HEALTHY: &str = "healthy";
const UNHEALTHY: &str = "unhealthy";

/// A change of one resource, as the source reports it.
#[derive(Clone, Debug)]
struct Change {
    version: i64,
    key: String,
    state: &'static str,
}

/// The observed system: resources with a state, a version that grows with every
/// change, and a log of changes that keeps only the last `retention` entries, as a
/// Kubernetes API server keeps a bounded window of resource versions.
struct World {
    version: i64,
    objects: BTreeMap<String, (i64, &'static str)>,
    log: VecDeque<Change>,
    retention: usize,
    /// What the source was asked for: objects returned by lists, events by watches.
    objects_read: u64,
    events_read: u64,
}

struct Gone;

impl World {
    fn new(objects: usize, retention: usize) -> Self {
        let mut world = Self {
            version: 0,
            objects: BTreeMap::new(),
            log: VecDeque::new(),
            retention,
            objects_read: 0,
            events_read: 0,
        };
        for index in 0..objects {
            world.change(&format!("ns-{}/pod-{index:04}", index % 3), HEALTHY);
        }
        world
    }

    fn change(&mut self, key: &str, state: &'static str) -> Change {
        self.version += 1;
        self.objects.insert(key.to_owned(), (self.version, state));
        let change = Change {
            version: self.version,
            key: key.to_owned(),
            state,
        };
        self.log.push_back(change.clone());
        while self.log.len() > self.retention {
            self.log.pop_front();
        }
        change
    }

    /// A scheduled read: every object as it is now. Costs one read per object.
    fn list(&mut self) -> (i64, Vec<Change>) {
        self.objects_read += self.objects.len() as u64;
        let all = self
            .objects
            .iter()
            .map(|(key, (version, state))| Change {
                version: *version,
                key: key.clone(),
                state,
            })
            .collect();
        (self.version, all)
    }

    /// A watch resumed after `from`: every change since, or `Gone` when the log no
    /// longer reaches back that far.
    fn watch(&mut self, from: i64) -> Result<Vec<Change>, Gone> {
        let oldest = self.log.front().map_or(self.version + 1, |c| c.version);
        if from + 1 < oldest {
            return Err(Gone);
        }
        let events: Vec<Change> = self
            .log
            .iter()
            .filter(|change| change.version > from)
            .cloned()
            .collect();
        self.events_read += events.len() as u64;
        Ok(events)
    }
}

async fn schema(pool: &PgPool) {
    for statement in [
        "CREATE SCHEMA IF NOT EXISTS observation_poc",
        "CREATE TABLE IF NOT EXISTS observation_poc.sources (
            id uuid PRIMARY KEY,
            checkpoint bigint NOT NULL DEFAULT 0,
            lease_owner text,
            lease_generation bigint NOT NULL DEFAULT 0,
            lease_expires_at timestamptz,
            writes bigint NOT NULL DEFAULT 0)",
        "CREATE TABLE IF NOT EXISTS observation_poc.observations (
            source_id uuid NOT NULL,
            key text NOT NULL,
            state text NOT NULL,
            version bigint NOT NULL,
            PRIMARY KEY (source_id, key))",
        "CREATE TABLE IF NOT EXISTS observation_poc.work (
            id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            source_id uuid NOT NULL,
            subject text NOT NULL,
            state text NOT NULL DEFAULT 'open',
            opened_at_version bigint NOT NULL)",
        "CREATE UNIQUE INDEX IF NOT EXISTS work_one_open ON observation_poc.work (source_id, subject)
            WHERE state = 'open'",
        "CREATE TABLE IF NOT EXISTS observation_poc.gaps (
            source_id uuid NOT NULL,
            after_version bigint NOT NULL,
            resumed_at_version bigint NOT NULL)",
        "CREATE TABLE IF NOT EXISTS observation_poc.deliveries (
            source_id uuid NOT NULL,
            delivery_id text NOT NULL,
            PRIMARY KEY (source_id, delivery_id))",
    ] {
        sqlx::query(statement).execute(pool).await.unwrap();
    }
}

/// One observer of one source. `generation` is the fencing token of its lease.
#[derive(Clone)]
struct Observer {
    pool: PgPool,
    source: Uuid,
    generation: i64,
}

#[derive(Debug, PartialEq, Eq)]
enum Admitted {
    /// Observations stored or refreshed, work opened.
    Stored { changed: i64, opened: i64 },
    /// The lease is somebody else's by now. Nothing was written.
    Fenced,
    /// A delivery that was admitted before. Nothing was written.
    Duplicate,
}

impl Observer {
    async fn new_source(pool: &PgPool) -> Uuid {
        let source = Uuid::now_v7();
        sqlx::query("INSERT INTO observation_poc.sources (id) VALUES ($1)")
            .bind(source)
            .execute(pool)
            .await
            .unwrap();
        source
    }

    /// Take the lease when it is free or expired. The generation grows by one, and
    /// every write of the holder names it.
    async fn claim(pool: &PgPool, source: Uuid, owner: &str) -> Option<Self> {
        let generation: Option<i64> = sqlx::query_scalar(
            "UPDATE observation_poc.sources
             SET lease_owner = $2, lease_generation = lease_generation + 1,
                 lease_expires_at = now() + interval '30 seconds'
             WHERE id = $1 AND (lease_expires_at IS NULL OR lease_expires_at < now())
             RETURNING lease_generation",
        )
        .bind(source)
        .bind(owner)
        .fetch_optional(pool)
        .await
        .unwrap();
        generation.map(|generation| Self {
            pool: pool.clone(),
            source,
            generation,
        })
    }

    async fn expire_lease(&self) {
        sqlx::query(
            "UPDATE observation_poc.sources SET lease_expires_at = now() - interval '1 second' WHERE id = $1",
        )
        .bind(self.source)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn checkpoint(&self) -> i64 {
        sqlx::query_scalar("SELECT checkpoint FROM observation_poc.sources WHERE id = $1")
            .bind(self.source)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Admission: the checkpoint, the observations and the work they open, in one
    /// transaction, and only while this observer still holds the lease.
    ///
    /// - An observation is stored once per key and replaced only by a newer version,
    ///   so a batch that is delivered again changes nothing.
    /// - Work is opened when a key is reported unhealthy at a version newer than the
    ///   one stored, and no work is open for it. Healthy observations open nothing.
    /// - `checkpoint` moves forward only. `None` leaves it (push has no position).
    async fn admit(&self, batch: &[Change], checkpoint: Option<i64>) -> Admitted {
        self.admit_delivery(batch, checkpoint, None).await
    }

    /// `admit`, for a batch that arrived as a delivery with an id. The id is stored
    /// in the same transaction as what the delivery carried: a delivery is marked as
    /// seen only if its observations are stored, so one that was refused or cut off
    /// can be sent again and is admitted then.
    async fn admit_delivery(
        &self,
        batch: &[Change],
        checkpoint: Option<i64>,
        delivery_id: Option<&str>,
    ) -> Admitted {
        let mut tx = self.pool.begin().await.unwrap();
        let held = sqlx::query(
            "UPDATE observation_poc.sources
             SET checkpoint = GREATEST(checkpoint, COALESCE($3, checkpoint)), writes = writes + 1
             WHERE id = $1 AND lease_generation = $2",
        )
        .bind(self.source)
        .bind(self.generation)
        .bind(checkpoint)
        .execute(&mut *tx)
        .await
        .unwrap();
        if held.rows_affected() == 0 {
            tx.rollback().await.unwrap();
            return Admitted::Fenced;
        }
        if let Some(delivery_id) = delivery_id {
            let new = sqlx::query(
                "INSERT INTO observation_poc.deliveries (source_id, delivery_id) VALUES ($1, $2)
                 ON CONFLICT DO NOTHING",
            )
            .bind(self.source)
            .bind(delivery_id)
            .execute(&mut *tx)
            .await
            .unwrap();
            if new.rows_affected() == 0 {
                tx.rollback().await.unwrap();
                return Admitted::Duplicate;
            }
        }
        if batch.is_empty() {
            tx.commit().await.unwrap();
            return Admitted::Stored {
                changed: 0,
                opened: 0,
            };
        }
        let keys: Vec<String> = batch.iter().map(|c| c.key.clone()).collect();
        let states: Vec<String> = batch.iter().map(|c| c.state.to_owned()).collect();
        let versions: Vec<i64> = batch.iter().map(|c| c.version).collect();
        let (changed, opened): (i64, i64) = sqlx::query_as(
            "WITH incoming AS (
                 SELECT * FROM UNNEST($2::text[], $3::text[], $4::bigint[]) AS t(key, state, version)),
             fresh AS (
                 SELECT i.* FROM incoming i
                 LEFT JOIN observation_poc.observations o ON o.source_id = $1 AND o.key = i.key
                 WHERE o.version IS NULL OR o.version < i.version),
             latest AS (
                 SELECT DISTINCT ON (key) key, state, version FROM fresh ORDER BY key, version DESC),
             stored AS (
                 INSERT INTO observation_poc.observations (source_id, key, state, version)
                 SELECT $1, key, state, version FROM latest
                 ON CONFLICT (source_id, key) DO UPDATE
                     SET state = EXCLUDED.state, version = EXCLUDED.version
                     WHERE observation_poc.observations.version < EXCLUDED.version
                 RETURNING key),
             opened AS (
                 INSERT INTO observation_poc.work (source_id, subject, opened_at_version)
                 SELECT $1, key, min(version) FROM fresh WHERE state = 'unhealthy' GROUP BY key
                 ON CONFLICT (source_id, subject) WHERE state = 'open' DO NOTHING
                 RETURNING id)
             SELECT (SELECT count(*) FROM stored), (SELECT count(*) FROM opened)",
        )
        .bind(self.source)
        .bind(&keys)
        .bind(&states)
        .bind(&versions)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        Admitted::Stored { changed, opened }
    }

    /// Push intake: a delivery with an id, at least once. A delivery seen before is
    /// acknowledged and changes nothing.
    async fn deliver(&self, delivery_id: &str, change: &Change) -> Admitted {
        self.admit_delivery(std::slice::from_ref(change), None, Some(delivery_id))
            .await
    }

    /// A watch from the stored checkpoint. When the source no longer has the changes
    /// since then, the gap is recorded and the current state is read instead: what
    /// is true now is known again, what happened in between is not.
    async fn watch(&self, world: &mut World) -> Admitted {
        let from = self.checkpoint().await;
        match world.watch(from) {
            Ok(events) => {
                let to = events.last().map(|c| c.version);
                self.admit(&events, to).await
            }
            Err(Gone) => {
                let (version, all) = world.list();
                sqlx::query(
                    "INSERT INTO observation_poc.gaps (source_id, after_version, resumed_at_version)
                     VALUES ($1, $2, $3)",
                )
                .bind(self.source)
                .bind(from)
                .bind(version)
                .execute(&self.pool)
                .await
                .unwrap();
                self.admit(&all, Some(version)).await
            }
        }
    }

    async fn count(&self, table: &str) -> i64 {
        let statement = match table {
            "work" => "SELECT count(*) FROM observation_poc.work WHERE source_id = $1",
            "observations" => "SELECT count(*) FROM observation_poc.observations WHERE source_id = $1",
            "gaps" => "SELECT count(*) FROM observation_poc.gaps WHERE source_id = $1",
            "unhealthy" => {
                "SELECT count(*) FROM observation_poc.observations WHERE source_id = $1 AND state = 'unhealthy'"
            }
            _ => unreachable!(),
        };
        sqlx::query_scalar(statement)
            .bind(self.source)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn writes(&self) -> i64 {
        sqlx::query_scalar("SELECT writes FROM observation_poc.sources WHERE id = $1")
            .bind(self.source)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

/// Resources whose stored state differs from the real one.
async fn wrong(world: &World, observer: &Observer) -> usize {
    let stored: Vec<(String, String)> =
        sqlx::query_as("SELECT key, state FROM observation_poc.observations WHERE source_id = $1")
            .bind(observer.source)
            .fetch_all(&observer.pool)
            .await
            .unwrap();
    stored
        .iter()
        .filter(|(key, state)| world.objects[key].1 != state.as_str())
        .count()
}

/// What happens in the observed system during one tick.
type Tick = Box<dyn Fn(&mut World)>;

const OBJECTS: usize = 200;
/// One tick is 30 seconds: the shortest interval a scheduled read is given.
const QUIET_TICKS: usize = 120;

#[tokio::test]
async fn observation_without_idle_model_calls() {
    let Some(url) = orbit_store::test_database_url() else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();
    schema(&pool).await;
    let observer = |owner: &'static str| {
        let pool = pool.clone();
        async move {
            let source = Observer::new_source(&pool).await;
            Observer::claim(&pool, source, owner).await.unwrap()
        }
    };

    // ---- 1. A quiet hour: 200 healthy resources, nothing changes. ----------------
    println!("\n1. One quiet hour, {OBJECTS} resources, a tick every 30 s");
    println!("   mode             source reads   database writes   work (model calls)");
    // Scheduled reads: a list at every tick.
    let mut world = World::new(OBJECTS, 1_000);
    let scheduled = observer("scheduled").await;
    let (version, all) = world.list();
    scheduled.admit(&all, Some(version)).await;
    let (reads, writes) = (world.objects_read, scheduled.writes().await);
    for _ in 0..QUIET_TICKS {
        let (version, all) = world.list();
        assert_eq!(
            scheduled.admit(&all, Some(version)).await,
            Admitted::Stored {
                changed: 0,
                opened: 0
            }
        );
    }
    let scheduled_reads = world.objects_read - reads;
    println!(
        "   scheduled reads  {scheduled_reads:>12}   {:>15}   {}",
        scheduled.writes().await - writes,
        scheduled.count("work").await
    );
    assert_eq!(scheduled_reads, (OBJECTS * QUIET_TICKS) as u64);
    assert_eq!(scheduled.count("work").await, 0);

    // A resumable watch: one list to start, then nothing arrives.
    let mut world = World::new(OBJECTS, 1_000);
    let watcher = observer("watch").await;
    let (version, all) = world.list();
    watcher.admit(&all, Some(version)).await;
    let (reads, writes) = (
        world.objects_read + world.events_read,
        watcher.writes().await,
    );
    for _ in 0..QUIET_TICKS {
        assert_eq!(
            watcher.watch(&mut world).await,
            Admitted::Stored {
                changed: 0,
                opened: 0
            }
        );
    }
    let watch_reads = world.objects_read + world.events_read - reads;
    println!(
        "   resumable watch  {watch_reads:>12}   {:>15}   {}",
        watcher.writes().await - writes,
        watcher.count("work").await
    );
    assert_eq!(watch_reads, 0);
    assert_eq!(watcher.count("work").await, 0);

    // Push intake: nobody sends anything.
    let pushed = observer("push").await;
    println!(
        "   push intake      {:>12}   {:>15}   {}",
        0,
        pushed.writes().await,
        pushed.count("work").await
    );
    assert_eq!((pushed.writes().await, pushed.count("work").await), (0, 0));

    // ---- 2. What each mode loses. -------------------------------------------------
    // The same script for all three: one resource breaks and stays broken, one
    // breaks and recovers between two ticks, and the observer is away for a while
    // during which a third breaks and a fourth breaks and recovers.
    println!("\n2. Loss: 4 incidents, 2 of them over before the next tick, observer away for 2");
    println!("   mode             work opened   still wrong at the end   gaps recorded");
    let away = |tick: usize| tick == 2 || tick == 3;

    // Scheduled reads see the state at each tick they are present for.
    let mut world = World::new(OBJECTS, 1_000);
    let scheduled = observer("scheduled").await;
    let (version, all) = world.list();
    scheduled.admit(&all, Some(version)).await;
    let mut ticks = Vec::new();
    {
        // The script is applied tick by tick so each mode reads at the same moments.
        let mut apply: Vec<Tick> = vec![
            Box::new(|w| {
                w.change("ns-0/pod-0000", UNHEALTHY);
            }),
            Box::new(|w| {
                w.change("ns-1/pod-0001", UNHEALTHY);
                w.change("ns-1/pod-0001", HEALTHY);
            }),
            Box::new(|w| {
                w.change("ns-2/pod-0002", UNHEALTHY);
            }),
            Box::new(|w| {
                w.change("ns-0/pod-0003", UNHEALTHY);
                w.change("ns-0/pod-0003", HEALTHY);
            }),
            Box::new(|_| {}),
        ];
        ticks.append(&mut apply);
    }
    for (tick, apply) in ticks.iter().enumerate() {
        apply(&mut world);
        if !away(tick) {
            let (version, all) = world.list();
            scheduled.admit(&all, Some(version)).await;
        }
    }
    let scheduled_work = scheduled.count("work").await;
    let scheduled_wrong = wrong(&world, &scheduled).await;
    println!(
        "   scheduled reads  {scheduled_work:>11}   {scheduled_wrong:>22}   {:>13}",
        scheduled.count("gaps").await
    );
    // The two lasting incidents are found; the two short ones never existed for it.
    assert_eq!((scheduled_work, scheduled_wrong), (2, 0));

    // A watch resumes from its checkpoint and gets every change, the short ones too.
    let mut world = World::new(OBJECTS, 1_000);
    let watcher = observer("watch").await;
    let (version, all) = world.list();
    watcher.admit(&all, Some(version)).await;
    for (tick, apply) in ticks.iter().enumerate() {
        apply(&mut world);
        if !away(tick) {
            watcher.watch(&mut world).await;
        }
    }
    let watch_work = watcher.count("work").await;
    println!(
        "   resumable watch  {watch_work:>11}   {:>22}   {:>13}",
        wrong(&world, &watcher).await,
        watcher.count("gaps").await
    );
    assert_eq!(watch_work, 4);
    assert_eq!(wrong(&world, &watcher).await, 0);
    assert_eq!(watcher.count("gaps").await, 0);

    // The same watch against a source that keeps only two changes: while it was away
    // the changes it needs were dropped. It says so, reads the current state, and
    // finds what is still broken. What came and went in the gap is not recovered.
    let mut world = World::new(OBJECTS, 2);
    let short = observer("watch, short history").await;
    let (version, all) = world.list();
    short.admit(&all, Some(version)).await;
    for (tick, apply) in ticks.iter().enumerate() {
        apply(&mut world);
        if !away(tick) {
            short.watch(&mut world).await;
        }
    }
    println!(
        "   watch, history 2 {:>11}   {:>22}   {:>13}",
        short.count("work").await,
        wrong(&world, &short).await,
        short.count("gaps").await
    );
    assert_eq!(short.count("gaps").await, 1, "the gap is on record");
    assert_eq!(wrong(&world, &short).await, 0);
    // Incidents 1 and 2 by the watch, incident 3 by the read after the gap.
    assert_eq!(short.count("work").await, 3);

    // Push: the sender delivers each change once and does not keep what it could
    // not deliver. Everything sent while the receiver was away is gone, including a
    // resource that is still broken.
    let mut world = World::new(OBJECTS, 1_000);
    let pushed = observer("push").await;
    let (version, all) = world.list();
    pushed.admit(&all, Some(version)).await;
    for (tick, apply) in ticks.iter().enumerate() {
        let before = world.version;
        apply(&mut world);
        if !away(tick) {
            for change in world.log.clone().iter().filter(|c| c.version > before) {
                assert!(matches!(
                    pushed
                        .deliver(&format!("d-{}", change.version), change)
                        .await,
                    Admitted::Stored { .. }
                ));
            }
        }
    }
    let push_wrong = wrong(&world, &pushed).await;
    println!(
        "   push intake      {:>11}   {push_wrong:>22}   {:>13}",
        pushed.count("work").await,
        pushed.count("gaps").await
    );
    assert_eq!(pushed.count("work").await, 2);
    assert_eq!(push_wrong, 1, "a broken resource nobody knows about");
    assert_eq!(
        pushed.count("gaps").await,
        0,
        "and no record that anything is missing"
    );
    // A scheduled read beside it repairs the state and opens the missing work. Two
    // rows change: the resource that is still broken, and the one that broke and
    // recovered unseen, whose state is the same at a newer version and opens nothing.
    let (version, all) = world.list();
    assert_eq!(
        pushed.admit(&all, Some(version)).await,
        Admitted::Stored {
            changed: 2,
            opened: 1
        }
    );
    assert_eq!(wrong(&world, &pushed).await, 0);

    // ---- 3. Replay. ---------------------------------------------------------------
    // Every world above ran the same script, so this log holds the same changes the
    // watch read. Everything it ever read is admitted again, and every push delivery is
    // sent again: no observation changes and no work is opened.
    let before = (
        watcher.count("work").await,
        watcher.count("observations").await,
    );
    let everything: Vec<Change> = world.log.iter().cloned().collect();
    assert_eq!(
        watcher.admit(&everything, None).await,
        Admitted::Stored {
            changed: 0,
            opened: 0
        }
    );
    assert_eq!(
        (
            watcher.count("work").await,
            watcher.count("observations").await
        ),
        before
    );
    let work = pushed.count("work").await;
    // Versions 201 to 203 are the three deliveries that arrived (ticks 1 and 2).
    for change in world
        .log
        .clone()
        .iter()
        .filter(|c| (201..=203).contains(&c.version))
    {
        assert_eq!(
            pushed
                .deliver(&format!("d-{}", change.version), change)
                .await,
            Admitted::Duplicate
        );
    }
    assert_eq!(pushed.count("work").await, work);
    println!("\n3. Replay: the whole history admitted again, every delivery sent again: 0 changes, 0 work");

    // ---- 4. Lease loss. -----------------------------------------------------------
    // The holder reads a batch and stalls. Its lease runs out, a second observer
    // takes over from the stored checkpoint and admits the same changes. The first
    // one wakes up and writes: it is refused, and nothing it holds is stored.
    let mut world = World::new(OBJECTS, 1_000);
    let source = Observer::new_source(&pool).await;
    let first = Observer::claim(&pool, source, "replica-a").await.unwrap();
    let (version, all) = world.list();
    first.admit(&all, Some(version)).await;
    assert!(
        Observer::claim(&pool, source, "replica-b").await.is_none(),
        "a held lease was taken"
    );
    world.change("ns-0/pod-0006", UNHEALTHY);
    let stale_batch = world.watch(first.checkpoint().await).ok().unwrap();
    let stale_to = stale_batch.last().map(|c| c.version);
    first.expire_lease().await;
    let second = Observer::claim(&pool, source, "replica-b").await.unwrap();
    assert_eq!(second.generation, first.generation + 1);
    assert_eq!(
        second.watch(&mut world).await,
        Admitted::Stored {
            changed: 1,
            opened: 1
        }
    );
    world.change("ns-0/pod-0006", HEALTHY);
    second.watch(&mut world).await;
    let checkpoint = second.checkpoint().await;
    assert_eq!(first.admit(&stale_batch, stale_to).await, Admitted::Fenced);
    assert_eq!(
        second.checkpoint().await,
        checkpoint,
        "the checkpoint went back"
    );
    assert_eq!(
        second.count("unhealthy").await,
        0,
        "a stale state was stored"
    );
    assert_eq!(second.count("work").await, 1);
    // A delivery that reaches the stalled holder is refused whole: its id is not
    // marked as seen, so the sender's second attempt, which reaches the new holder,
    // is admitted and opens the work. Marking the id first would have lost it.
    let late = world.change("ns-1/pod-0007", UNHEALTHY);
    assert_eq!(first.deliver("d-late", &late).await, Admitted::Fenced);
    assert_eq!(
        second.deliver("d-late", &late).await,
        Admitted::Stored {
            changed: 1,
            opened: 1
        }
    );
    assert_eq!(second.deliver("d-late", &late).await, Admitted::Duplicate);
    assert_eq!(second.count("work").await, 2);
    println!("4. Lease loss: the stalled holder's write is refused; 1 work item per incident, checkpoint intact; a delivery it refused is admitted when sent again");

    // ---- 5. A burst of 10,000 observations. ---------------------------------------
    // Fifty resources flap two hundred times each. The watch admits them in batches
    // of 500. One work item per resource is open at the end, whatever the count.
    let mut world = World::new(OBJECTS, 20_000);
    let burst = observer("burst").await;
    let (version, all) = world.list();
    burst.admit(&all, Some(version)).await;
    for round in 0..100 {
        for index in 0..50 {
            let key = format!("ns-{}/pod-{index:04}", index % 3);
            world.change(&key, UNHEALTHY);
            world.change(&key, if round == 99 { UNHEALTHY } else { HEALTHY });
        }
    }
    let started = Instant::now();
    let (mut admitted, mut batches) = (0, 0);
    loop {
        let from = burst.checkpoint().await;
        let events = world.watch(from).ok().unwrap();
        if events.is_empty() {
            break;
        }
        for chunk in events.chunks(500) {
            let to = chunk.last().map(|c| c.version);
            assert!(matches!(
                burst.admit(chunk, to).await,
                Admitted::Stored { .. }
            ));
            admitted += chunk.len();
            batches += 1;
        }
    }
    let elapsed = started.elapsed();
    assert_eq!(admitted, 10_000);
    assert_eq!(burst.count("work").await, 50);
    assert_eq!(burst.count("observations").await, OBJECTS as i64);
    assert_eq!(burst.count("unhealthy").await, 50);
    println!(
        "5. Burst: {admitted} observations in {batches} batches, {} ms, {} work items, {} observation rows",
        elapsed.as_millis(),
        burst.count("work").await,
        burst.count("observations").await
    );
    // Generous: the point is that it is bounded, not that it is fast.
    assert!(elapsed.as_secs() < 30, "{elapsed:?}");
    // The same burst again, as after a crash before the checkpoint was stored.
    let everything: Vec<Change> = world.log.iter().cloned().collect();
    for chunk in everything.chunks(500) {
        assert_eq!(
            burst.admit(chunk, None).await,
            Admitted::Stored {
                changed: 0,
                opened: 0
            }
        );
    }
    assert_eq!(burst.count("work").await, 50);
}
