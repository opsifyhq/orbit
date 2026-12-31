#[tokio::test]
#[ignore = "seed and restart the disposable database with scripts/test-decision-restart.sh"]
async fn replay_persisted_decisions_after_restart() {
    use orbit_contracts::work_contract::{admit, Support};
    use orbit_contracts::work_decision::{Decision, Verdict};
    use serde_json::Value;
    let pool = sqlx::PgPool::connect(
        &orbit_store::test_database_url().expect("requires the disposable test database"),
    )
    .await
    .unwrap();
    let rows: Vec<(Value, Value)> = sqlx::query_as("SELECT decision, contract FROM work_decisions")
        .fetch_all(&pool)
        .await
        .unwrap();
    let mut kinds = std::collections::BTreeSet::new();
    for (record, contract) in rows {
        let contract = admit(&contract, &Support::of_this_build()).unwrap();
        let decision: Decision = serde_json::from_value(record.clone()).unwrap();
        let Verdict::Final(replay) = decision.replay(&contract) else {
            panic!("no final decision after restart")
        };
        assert!(
            serde_json::to_value(&*replay).unwrap() == record,
            "replay diverged from stored evidence"
        );
        kinds.insert(record["bound"]["run"]["kind"].as_str().unwrap().to_string());
    }
    assert!(
        kinds.contains("execution") && kinds.contains("team_run"),
        "missing decision type: {kinds:?}"
    );

    let (org,incident,receipt): (uuid::Uuid,uuid::Uuid,uuid::Uuid) = sqlx::query_as(
        "SELECT i.org_id,i.id,b.receipt_id FROM deployment_inbox b JOIN incidents i ON i.id=b.incident_id")
        .fetch_one(&pool).await.unwrap();
    let store = orbit_store::Store::connect(&orbit_store::test_database_url().unwrap(), 2)
        .await
        .unwrap();
    let replay = store.diagnosis_receipt(org, incident).await.unwrap();
    assert_eq!(replay["receiptId"], serde_json::json!(receipt));
    assert_eq!(replay["provenanceVerified"], true);
    assert_eq!(replay["assessment"]["evaluator"], "readiness.v1");
    assert_eq!(replay["assessment"]["partial"], true);
    assert_eq!(replay["assessment"]["missing"].as_array().unwrap().len(), 6);
}
