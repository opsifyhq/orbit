//! Store side of the change lifecycle (#86): skill versions, the 0074 backfill and change
//! proposals. Skipped unless `ORBIT_TEST_DATABASE_URL` is set.

use std::sync::Arc;

use base64::Engine;
use orbit_domain::UserRole;
use orbit_security::SecretCipher;
use orbit_store::{NewChangeProposal, SkillChange, Store, StoreError};
use serde_json::json;
use uuid::Uuid;

async fn test_store() -> Option<Store> {
    let url = orbit_store::test_database_url()?;
    let key = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
    let cipher = Arc::new(SecretCipher::from_base64_key(&key).unwrap());
    let store = Store::connect(&url, 5)
        .await
        .expect("connect")
        .with_cipher(cipher);
    store.migrate().await.expect("migrate");
    Some(store)
}

async fn seed_org(store: &Store) -> (Uuid, Uuid) {
    let org = store
        .create_organization(
            &format!("changes-{}", Uuid::now_v7()),
            "Changes",
            orbit_domain::OrganizationMode::Personal,
        )
        .await
        .unwrap();
    let user = store
        .ensure_user(org.id, "owner@changes.test", "Owner", UserRole::Owner)
        .await
        .unwrap();
    (org.id, user.id)
}

fn change<'a>(content: &'a str) -> SkillChange<'a> {
    SkillChange {
        name: None,
        description: None,
        content: Some(content),
        files: None,
        required_tools: None,
    }
}

#[tokio::test]
async fn skill_saves_keep_versions_and_refuse_stale_writes() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let files = json!({ "scripts/run.sh": "echo 1\n" });
    let skill = store
        .create_skill_by(
            org,
            Some(user),
            "deploy",
            "Deploy",
            "Ship it",
            "one\n",
            &files,
            &[],
        )
        .await
        .unwrap();
    assert_eq!(skill.version, 1);

    let (skill, changed) = store
        .update_skill_versioned(org, skill.id, Some(user), &change("two\n"), Some(1))
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(skill.version, 2);

    // Nothing changed: no new version.
    let (same, changed) = store
        .update_skill_versioned(org, skill.id, Some(user), &change("two\n"), None)
        .await
        .unwrap();
    assert!(!changed);
    assert_eq!(same.version, 2);

    // Written against version 1 while the skill is at 2.
    let stale = store
        .update_skill_versioned(org, skill.id, Some(user), &change("three\n"), Some(1))
        .await;
    assert!(matches!(stale, Err(StoreError::Conflict(_))), "{stale:?}");

    let versions = store.list_skill_versions(org, skill.id).await.unwrap();
    let numbers: Vec<i32> = versions.iter().map(|version| version.version).collect();
    assert_eq!(numbers, [2, 1]);
    assert_eq!(versions[1].file_count, 1);
    assert_eq!(versions[1].content_bytes, 4);
    assert_eq!(versions[0].created_by, Some(user));
    let first = store.get_skill_version(org, skill.id, 1).await.unwrap();
    assert_eq!(first.content, "one\n");
    assert_eq!(first.files, files);
    assert_ne!(first.checksum, versions[0].checksum);

    // Another organization cannot read them.
    let (other, _) = seed_org(&store).await;
    assert!(store.get_skill_version(other, skill.id, 1).await.is_err());
    assert!(store
        .list_skill_versions(other, skill.id)
        .await
        .map(|rows| rows.is_empty())
        .unwrap_or(true));
}

/// The 0074 backfill computes the same checksum as a version written by the store, so a
/// backfilled skill and a newly saved one with the same content compare as equal.
#[tokio::test]
async fn backfilled_versions_match_store_written_versions() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let skill = store
        .create_skill_by(
            org,
            Some(user),
            &format!("backfill-{}", &Uuid::now_v7().simple().to_string()[20..]),
            "Ünïcode – skill",
            "Uses \"quotes\" and\nnew lines",
            "---\nname: x\n---\nBody ✓\n",
            &json!({ "b.txt": "2", "a/scripts/run.py": "print('hi')\n" }),
            &[],
        )
        .await
        .unwrap();
    let written = store.get_skill_version(org, skill.id, 1).await.unwrap();

    // Pretend the skill predates the migration, then run its backfill statement.
    sqlx::query("DELETE FROM skill_versions WHERE skill_id = $1")
        .bind(skill.id)
        .execute(store.pool())
        .await
        .unwrap();
    let migration = include_str!("../migrations/0074_change_lifecycle.sql");
    let start = migration.find("INSERT INTO skill_versions").unwrap();
    let end = start + migration[start..].find(';').unwrap();
    // Replay it for this skill only. Over every skill in a shared database, another
    // test's concurrent delete broke the insert with a foreign-key error.
    let statement = &migration[start..end];
    assert_eq!(statement.matches("FROM skills s\n").count(), 1);
    let scoped = statement.replace("FROM skills s\n", "FROM skills s WHERE s.id = $1\n");
    sqlx::query(sqlx::AssertSqlSafe(scoped))
        .bind(skill.id)
        .execute(store.pool())
        .await
        .unwrap();

    let backfilled = store.get_skill_version(org, skill.id, 1).await.unwrap();
    assert_eq!(backfilled.checksum, written.checksum);
    assert_eq!(backfilled.content, written.content);
    assert_eq!(backfilled.files, written.files);
}

#[tokio::test]
async fn stale_approvals_change_nothing_and_decisions_happen_once() {
    let Some(store) = test_store().await else {
        return;
    };
    let (org, user) = seed_org(&store).await;
    let skill = store
        .create_skill_by(
            org,
            Some(user),
            "notes",
            "Notes",
            "",
            "v1\n",
            &json!({}),
            &[],
        )
        .await
        .unwrap();
    let proposed =
        json!({ "name": "Notes", "description": "", "content": "proposed\n", "files": {} });
    let new = |base_version: i32| NewChangeProposal {
        org_id: org,
        resource_type: "skill",
        resource_id: skill.id,
        base_version,
        proposed: &proposed,
        reason: "",
        kind: "edit",
        restore_from: None,
        author_type: "user",
        author_user_id: Some(user),
        author_email: Some("owner@changes.test"),
        author_token_id: None,
        client: None,
    };
    let stale = store.create_change_proposal(&new(1)).await.unwrap();
    // Someone saves version 2 directly.
    store
        .update_skill_versioned(org, skill.id, Some(user), &change("human\n"), Some(1))
        .await
        .unwrap();
    let refused = store
        .approve_skill_change(
            org,
            stale.id,
            &SkillChange {
                name: Some("Notes"),
                description: Some(""),
                content: Some("proposed\n"),
                files: Some(&json!({})),
                required_tools: None,
            },
            Some(user),
            "owner@changes.test",
            None,
        )
        .await;
    assert!(
        matches!(refused, Err(StoreError::Conflict(_))),
        "{refused:?}"
    );
    assert_eq!(
        store.get_skill(org, skill.id).await.unwrap().content,
        "human\n"
    );
    assert_eq!(
        store
            .get_change_proposal(org, stale.id)
            .await
            .unwrap()
            .status,
        "pending"
    );

    let rejected = store
        .close_change_proposal(
            org,
            stale.id,
            "rejected",
            user,
            "owner@changes.test",
            Some("no"),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status, "rejected");
    assert_eq!(rejected.decision_note.as_deref(), Some("no"));
    let again = store
        .close_change_proposal(org, stale.id, "withdrawn", user, "owner@changes.test", None)
        .await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    let invalid = store
        .close_change_proposal(org, stale.id, "approved", user, "owner@changes.test", None)
        .await;
    assert!(invalid.is_err());

    // Deleting the skill removes its proposals.
    store.create_change_proposal(&new(2)).await.unwrap();

    // The author's own proposal does not wait for the author, unless the organization lets
    // people approve their own (#966).
    use orbit_store::access::ResourceAccess;
    let waiting = |who: uuid::Uuid| {
        let store = &store;
        async move {
            store
                .count_pending_change_proposals(org, Some(&ResourceAccess::new(who, true, vec![])))
                .await
                .unwrap()
        }
    };
    assert_eq!(waiting(user).await, 0);
    assert_eq!(waiting(uuid::Uuid::now_v7()).await, 1);
    store
        .set_change_review_policy(org, "all", false, user)
        .await
        .unwrap();
    assert_eq!(waiting(user).await, 1);
    store.delete_skill(org, skill.id).await.unwrap();
    assert!(store.get_change_proposal(org, stale.id).await.is_err());
}
