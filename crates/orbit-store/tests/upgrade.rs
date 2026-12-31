//! An upgrade of a database that holds work (#695): rows written at migration 0095,
//! before runs could be bound to a repository by id, are migrated to the current
//! schema and read with the current store.
//!
//! The test creates a database of its own next to `ORBIT_TEST_DATABASE_URL` and drops
//! it afterwards, so the role in that URL needs `CREATEDB`.

use orbit_contracts::binding::DeliveryBinding;
use orbit_contracts::completion::GithubCompletionSnapshot;
use orbit_domain::completion::GithubCompletionPolicy;
use orbit_store::Store;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The last migration before version 2 bindings got tables of their own.
const BEFORE: i64 = 95;

/// The same server, another database.
fn sibling(url: &str, database: &str) -> String {
    let (location, query) = match url.split_once('?') {
        Some((location, query)) => (location, format!("?{query}")),
        None => (url, String::new()),
    };
    let (server, _) = location.rsplit_once('/').expect("a database in the URL");
    format!("{server}/{database}{query}")
}

#[tokio::test]
async fn a_database_with_work_at_0095_upgrades_and_reads_as_before() {
    let Some(url) = orbit_store::test_database_url() else {
        return;
    };
    let admin = PgPool::connect(&url).await.expect("connect");
    let database = format!("orbit_upgrade_{}", Uuid::now_v7().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&admin)
        .await
        .expect("create a database for the upgrade (the test role needs CREATEDB)");
    // The body runs as a task, so its database is dropped whether or not it passes.
    let outcome = tokio::spawn(upgrade(sibling(&url, &database))).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {database} WITH (FORCE)"
    )))
    .execute(&admin)
    .await
    .expect("drop the upgrade database");
    if let Err(failure) = outcome {
        std::panic::resume_unwind(failure.into_panic());
    }
}

async fn upgrade(url: String) {
    let store = Store::connect(&url, 3).await.expect("connect");
    let pool = store.pool().clone();
    sqlx::migrate!("./migrations")
        .run_to(BEFORE, &pool)
        .await
        .expect("migrate to 0095");
    let applied: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(applied, BEFORE);

    // ---- What an installation held at 0095 ----
    let ids: Vec<Uuid> = (0..24).map(|_| Uuid::now_v7()).collect();
    let (org, agent, version, team) = (ids[0], ids[1], ids[2], ids[3]);
    sqlx::query("INSERT INTO organizations (id, slug, name) VALUES ($1, 'upgrade', 'Upgrade')")
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agents (id, org_id, slug, name) VALUES ($1, $2, 'worker', 'Worker')")
        .bind(agent)
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_versions (id, org_id, agent_id, version, spec, checksum)
         VALUES ($1, $2, $3, 1, '{}'::jsonb, 'none')",
    )
    .bind(version)
    .bind(org)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_teams (id, org_id, name, definition) VALUES ($1, $2, 'team', '{}'::jsonb)",
    )
    .bind(team)
    .bind(org)
    .execute(&pool)
    .await
    .unwrap();

    // An organization-wide output, and one of an agent that is deleted after the upgrade.
    let (leaving, wide, targeted) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    sqlx::query("INSERT INTO agents (id, org_id, slug, name) VALUES ($1, $2, 'gone', 'Gone')")
        .bind(leaving)
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    for (id, name, agents) in [(wide, "all", vec![]), (targeted, "one", vec![leaving])] {
        sqlx::query(
            "INSERT INTO outputs (id, org_id, name, kind, agent_ids, events, secret_ref)
             VALUES ($1, $2, $3, 'webhook', $4, '{succeeded}', 'output/none')",
        )
        .bind(id)
        .bind(org)
        .bind(name)
        .bind(agents)
        .execute(&pool)
        .await
        .unwrap();
    }

    // One piece of work: a run, its queue item and its one execution.
    struct Work {
        run: Uuid,
        item: Uuid,
        execution: Uuid,
    }
    let work = |n: usize,
                key: &'static str,
                run_status: &'static str,
                item_status: &'static str,
                execution_status: &'static str,
                input: Value,
                delivery: Option<Value>| {
        let pool = pool.clone();
        let (run, item, execution) = (ids[4 + 3 * n], ids[5 + 3 * n], ids[6 + 3 * n]);
        async move {
            sqlx::query(
                "INSERT INTO team_runs (id, org_id, team_id, status, input, delivery, finished_at)
                 VALUES ($1, $2, $3, $4, $5, $6,
                         CASE WHEN $4 IN ('succeeded','failed','cancelled') THEN now() END)",
            )
            .bind(run)
            .bind(org)
            .bind(team)
            .bind(run_status)
            .bind(&input)
            .bind(&delivery)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO team_queue_items
                     (id, org_id, team_id, external_key, repository, status, team_run_id)
                 VALUES ($1, $2, $3, $4, split_part($4, '#', 1), $5, $6)",
            )
            .bind(item)
            .bind(org)
            .bind(team)
            .bind(key)
            .bind(item_status)
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO executions
                     (id, org_id, agent_id, agent_version_id, agent_name, harness_kind,
                      status, team_run_id)
                 VALUES ($1, $2, $3, $4, 'worker', 'mock', $5, $6)",
            )
            .bind(execution)
            .bind(org)
            .bind(agent)
            .bind(version)
            .bind(execution_status)
            .bind(run)
            .execute(&pool)
            .await
            .unwrap();
            Work {
                run,
                item,
                execution,
            }
        }
    };
    // The two contracts a run could carry at 0095, built by the contract types: a
    // GitHub snapshot (version 1), and a binding by project id (version 2) with the
    // policy in the run's definition snapshot.
    let policy = json!({"version":"v1","goal":{"kind":"tested_pull_request","baseBranch":"main",
        "headPrefix":"orbit/","requiredChecks":["node-test-v1"]}});
    let typed: GithubCompletionPolicy = serde_json::from_value(policy.clone()).unwrap();
    let connection = Uuid::now_v7();
    let github = |key: &str| {
        let snapshot =
            GithubCompletionSnapshot::capture(connection, "acme/app", key, None, &typed).unwrap();
        json!({"externalKey": key, "task": "fix it", "completionSnapshot": snapshot})
    };
    let gitlab = |n: usize, key: &str| {
        let project = serde_json::from_value(json!({
            "instance": {"kind": "gitlab", "origin": "https://gitlab.example.test"},
            "id": 4711, "path": "acme/platform/api"}))
        .unwrap();
        let binding = DeliveryBinding::freeze(
            org,
            project,
            key,
            None,
            None,
            &typed,
            ids[4 + 3 * n],
            connection,
        )
        .unwrap();
        json!({"externalKey": key, "deliveryBinding": binding,
            "definition": {"workSource": {"completionPolicy": policy}}})
    };

    // A GitHub run that completed under a frozen policy, with its check, its write,
    // what ORBIT read back, and its issue updates.
    let completed = work(
        0,
        "acme/app#1",
        "succeeded",
        "succeeded",
        "succeeded",
        github("acme/app#1"),
        Some(json!({"result": "completed"})),
    )
    .await;
    sqlx::query(
        "INSERT INTO execution_checks (execution_id, dispatched_at, repository, report)
         VALUES ($1, now(), 'acme/app', $2)",
    )
    .bind(completed.execution)
    .bind(json!({"check":"node-test-v1","phase":"final","result":"passed","exitCode":0}))
    .execute(&pool)
    .await
    .unwrap();
    // The receipt in the shape the worker endpoint stored at 0095.
    const SHA: &str = "2222222222222222222222222222222222222222";
    const BASE: &str = "1111111111111111111111111111111111111111";
    let write = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO github_write_receipts (execution_id, write_id, intent, confirmation, confirmed_at)
         VALUES ($1, $2, $3, $4, now())",
    )
    .bind(completed.execution)
    .bind(write)
    .bind(json!({"version":1,"writeId":write,"capability":"pulls.create",
        "dispatchedAt":"2026-11-02T10:00:00Z","connectionId":connection,"repository":"acme/app",
        "branch":"orbit/issue-1","base":"main","sha":SHA}))
    .bind(json!({"writeId":write,"capability":"pulls.create","repository":"acme/app",
        "branch":"orbit/issue-1","sha":SHA,
        "pull":{"number":12,"id":9012,"base":"main","baseSha":BASE}}))
    .execute(&pool)
    .await
    .unwrap();
    let observed = json!({"pull": 12, "remote": {"pulls": [
        {"id": 9011, "number": 11, "state": "closed"},
        {"id": 9012, "number": 12, "state": "open"}]}});
    sqlx::query(
        "INSERT INTO github_delivery_verifications (team_run_id, org_id, status, reason, observed)
         VALUES ($1, $2, 'verified', 'Matches the recorded intent.', $3)",
    )
    .bind(completed.run)
    .bind(org)
    .bind(&observed)
    .execute(&pool)
    .await
    .unwrap();
    for (operation, state) in [("comment", "synchronized"), ("labels", "pending")] {
        sqlx::query(
            "INSERT INTO team_issue_sync
                 (team_run_id, operation, org_id, team_id, queue_item_id, repository, issue,
                  outcome, marker, state)
             VALUES ($1, $2, $3, $4, $5, 'acme/app', 1, 'done', $6, $7)",
        )
        .bind(completed.run)
        .bind(operation)
        .bind(org)
        .bind(team)
        .bind(completed.item)
        .bind(Uuid::now_v7())
        .bind(state)
        .execute(&pool)
        .await
        .unwrap();
    }

    // A GitHub item already held after an incomplete write.
    let held = work(
        1,
        "acme/app#2",
        "failed",
        "failed",
        "failed",
        github("acme/app#2"),
        Some(json!({"result": "partial"})),
    )
    .await;
    sqlx::query(
        "UPDATE team_queue_items SET recovery_hold = 'write_attempted', held_run_id = $2 WHERE id = $1",
    )
    .bind(held.item)
    .bind(held.run)
    .execute(&pool)
    .await
    .unwrap();

    // A GitLab run from before policies applied to GitLab: no policy, no binding.
    let legacy = work(
        2,
        "acme/platform/api#2",
        "succeeded",
        "succeeded",
        "succeeded",
        json!({"task": "answer"}),
        None,
    )
    .await;

    // A GitLab run bound by project id that failed after a reviewer approved its
    // push. Nothing recorded what became of the write, and nothing held the item.
    let unrecorded = work(
        3,
        "acme/platform/api#3",
        "failed",
        "failed",
        "failed",
        gitlab(3, "acme/platform/api#3"),
        Some(json!({"result": "unverified"})),
    )
    .await;
    sqlx::query(
        "INSERT INTO approvals (id, org_id, execution_id, status, requested_action)
         VALUES ($1, $2, $3, 'approved', $4)",
    )
    .bind(Uuid::now_v7())
    .bind(org)
    .bind(unrecorded.execution)
    .bind(json!({"connector": "gitlab", "capability": "repo.push"}))
    .execute(&pool)
    .await
    .unwrap();

    // The same, without any write: there is nothing to hold.
    let clean = work(
        4,
        "acme/platform/api#4",
        "failed",
        "failed",
        "failed",
        gitlab(4, "acme/platform/api#4"),
        Some(json!({"result": "incomplete"})),
    )
    .await;

    // Work in flight: a run whose execution waits for a worker.
    let waiting = work(
        5,
        "acme/app#5",
        "running",
        "running",
        "queued",
        github("acme/app#5"),
        None,
    )
    .await;

    let snapshot = |table: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(format!(
                "SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text), '[]'::jsonb)
                 FROM {table} t"
            )))
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let receipts_before = snapshot("github_write_receipts").await;
    let verifications_before = snapshot("github_delivery_verifications").await;
    let runs_before = snapshot("team_runs").await;

    // A run that ended just before outcomes were recorded (0132) keeps its marker.
    sqlx::migrate!("./migrations")
        .run_to(131, &pool)
        .await
        .expect("migrate to 0131");
    sqlx::query("UPDATE executions SET action_not_done = true WHERE id = $1")
        .bind(completed.execution)
        .execute(&pool)
        .await
        .unwrap();

    // The old observer kept the target even when its duty was superseded
    // or retired. A paused duty must survive the same migration unchanged.
    sqlx::migrate!("./migrations")
        .run_to(142, &pool)
        .await
        .expect("migrate to 0142");
    let mut bindings = vec![];
    for (state, version, released) in [
        ("active", 2, true),
        ("retired", 1, true),
        ("paused", 1, false),
    ] {
        let duty = Uuid::now_v7();
        let source = Uuid::now_v7();
        sqlx::query("INSERT INTO responsibilities(id,org_id,name,state,current_version,owner_user_id,retired_at)
            VALUES($1,$2,$3,$3,$4,$5,CASE WHEN $3='retired' THEN now() END)")
            .bind(duty).bind(org).bind(state).bind(version).bind(Uuid::now_v7())
            .execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO responsibility_versions(responsibility_id,version,org_id,spec,digest)
            SELECT $1,n,$2,'{}','fixture' FROM generate_series(1,$3) n",
        )
        .bind(duty)
        .bind(org)
        .bind(version)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO intake_sources(id,org_id,kind,descriptor)
            VALUES($1,$2,'kubernetes.deployment.v1','{}')",
        )
        .bind(source)
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO deployment_duties(source_id,org_id,responsibility_id,version,profile_id,connection_id,target)
            VALUES($1,$2,$3,1,gen_random_uuid(),gen_random_uuid(),$4)")
            .bind(source).bind(org).bind(duty).bind(json!({"uid":state})).execute(&pool).await.unwrap();
        bindings.push((source, released));
    }

    // ---- The upgrade ----
    store
        .migrate()
        .await
        .expect("migrate to the current schema");
    let after: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(after > BEFORE);
    // Applying it again changes nothing.
    store.migrate().await.expect("migrate again");

    for (source, released) in bindings {
        let actual: bool = sqlx::query_scalar(
            "SELECT released_at IS NOT NULL FROM deployment_duties WHERE source_id=$1",
        )
        .bind(source)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(actual, released);
    }

    // Version 1 records were not rewritten or copied, and runs keep what was frozen.
    assert_eq!(snapshot("github_write_receipts").await, receipts_before);
    assert_eq!(
        snapshot("github_delivery_verifications").await,
        verifications_before
    );
    // Runs got three columns since (0113, 0128, 0136), empty on every row; nothing else differs.
    let runs_after: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(t) - 'work_advance_claimed_at'
                                       - 'outcome_comment_posted_at'
                                       - 'outcome_due_at'
                                   ORDER BY (to_jsonb(t) - 'work_advance_claimed_at'
                                                 - 'outcome_comment_posted_at'
                                                 - 'outcome_due_at')::text),
                         '[]'::jsonb)
         FROM team_runs t",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(runs_after, runs_before);
    let turns: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM team_runs
         WHERE work_advance_claimed_at IS NOT NULL OR outcome_comment_posted_at IS NOT NULL
            OR outcome_due_at IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(turns, 0);
    for table in ["bound_write_receipts", "bound_delivery_verifications"] {
        assert_eq!(snapshot(table).await, json!([]), "{table}");
    }

    // Deleting an agent takes its own output along and leaves the organization-wide one.
    store.delete_agent(org, leaving).await.unwrap();
    assert!(store.get_output(org, targeted).await.is_err());
    assert!(store.get_output(org, wide).await.is_ok());

    // The current store reads the old rows, and each run's contract decodes as the
    // kind it was: a GitHub snapshot, a binding of its own attempt, or none.
    let run = store.get_team_run(org, completed.run).await.unwrap();
    assert_eq!(run.delivery, Some(json!({"result": "completed"})));
    let frozen = GithubCompletionSnapshot::from_run_input(&run.input)
        .unwrap()
        .unwrap();
    assert_eq!((frozen.repository.as_str(), frozen.issue), ("acme/app", 1));
    assert_eq!(
        DeliveryBinding::from_run_input(run.id, &run.input),
        Ok(None)
    );
    let bound = store.get_team_run(org, unrecorded.run).await.unwrap();
    let binding = DeliveryBinding::from_run_input(bound.id, &bound.input)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            binding.work.repository.id,
            binding.work.issue,
            binding.attempt
        ),
        (Some(4711), 3, unrecorded.run)
    );
    assert_eq!(
        GithubCompletionSnapshot::from_run_input(&bound.input),
        Ok(None)
    );
    let old = store.get_team_run(org, legacy.run).await.unwrap();
    assert_eq!(
        GithubCompletionSnapshot::from_run_input(&old.input),
        Ok(None)
    );
    assert_eq!(
        DeliveryBinding::from_run_input(old.id, &old.input),
        Ok(None)
    );
    assert_eq!(
        store
            .github_write_receipts(completed.run)
            .await
            .unwrap()
            .len(),
        1
    );
    let verification = store
        .get_delivery_verification(org, completed.run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(verification.status, "verified");
    assert_eq!(verification.observed, observed);
    // A version 1 check receipt names no attempt, instance or project id.
    let unbound: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM execution_checks
         WHERE execution_id = $1 AND attempt_digest IS NULL AND repository_id IS NULL
           AND instance IS NULL",
    )
    .bind(completed.execution)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unbound, 1);
    // Issue updates planned before code hosts were recorded are GitHub's, with no
    // hold, and the one still pending is still due.
    let sync = store.issue_sync(org, completed.run).await.unwrap();
    assert_eq!(sync.len(), 2);
    let provenance: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT operation, provider, instance, hold FROM team_issue_sync
         WHERE team_run_id = $1 ORDER BY operation",
    )
    .bind(completed.run)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        provenance,
        [
            ("comment".to_owned(), "github".to_owned(), None, None),
            ("labels".to_owned(), "github".to_owned(), None, None)
        ]
    );
    assert_eq!(
        store.due_issue_sync(200, Some(org)).await.unwrap(),
        [(completed.run, "labels".to_owned())]
    );
    // The change request the verification matched, as last read: one row, the open
    // one, not the closed neighbour.
    let states: Vec<(Uuid, i64, i64, String)> = sqlx::query_as(
        "SELECT team_run_id, change_id, change_number, state FROM task_remote_states",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(states, [(completed.run, 9012, 12, "open".to_owned())]);

    // Holds. The GitHub hold is kept; the bound run with an approved push and no
    // record of it is now held, by its own run; a bound run that wrote nothing, a
    // legacy run and work in flight are not.
    let queue = store.list_team_queue(org, team, 50, None).await.unwrap();
    assert_eq!(queue.len(), 6);
    let hold = |item: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<Uuid>, Option<String>)>(
                "SELECT recovery_hold, held_run_id, owner_key FROM team_queue_items WHERE id = $1",
            )
            .bind(item)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        hold(held.item).await,
        (Some("write_attempted".into()), Some(held.run), None)
    );
    assert_eq!(
        hold(unrecorded.item).await,
        (Some("write_unrecorded".into()), Some(unrecorded.run), None)
    );
    for item in [completed.item, legacy.item, clean.item, waiting.item] {
        assert_eq!(hold(item).await, (None, None, None));
    }

    for (execution, not_done) in [(completed.execution, true), (waiting.execution, false)] {
        let run = store.get_execution(org, execution).await.unwrap();
        assert_eq!((run.action_not_done, run.action_unknown), (not_done, false));
    }

    // Work in flight asks nothing new of a worker: no guarantee is required of the
    // execution that was queued before workers declared any.
    let queued = store.get_execution(org, waiting.execution).await.unwrap();
    assert_eq!(queued.status.as_str(), "queued");
    let (required, credited): (Vec<String>, Option<Value>) = sqlx::query_as(
        "SELECT required_guarantees, worker_guarantees FROM executions WHERE id = $1",
    )
    .bind(waiting.execution)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((required, credited), (vec![], None));
    pool.close().await;
}
