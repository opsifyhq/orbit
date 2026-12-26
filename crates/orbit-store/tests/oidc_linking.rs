//! OIDC email-linking rules of `Store::upsert_oidc_user` (issue #192).

use std::sync::Arc;

use base64::Engine;
use orbit_domain::{OrganizationMode, UserRole};
use orbit_security::SecretCipher;
use orbit_store::identity::OidcWrite;
use orbit_store::{Store, StoreError};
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

/// The OIDC identity index is global, so every test uses its own issuer.
fn issuer() -> String {
    format!("https://idp-{}.test", Uuid::now_v7())
}

async fn seed_org(store: &Store) -> Uuid {
    let slug = format!("oidc-{}", Uuid::now_v7());
    store
        .create_organization(&slug, "OIDC Org", OrganizationMode::Personal)
        .await
        .expect("org")
        .id
}

#[tokio::test]
async fn second_subject_with_same_email_is_refused_and_user_unchanged() {
    let Some(store) = test_store().await else {
        return;
    };
    let org = seed_org(&store).await;
    let issuer = issuer();
    let issuer = issuer.as_str();
    let first = store
        .upsert_oidc_user(
            org,
            issuer,
            "sub-1",
            Some("alice@test.local"),
            None,
            UserRole::Viewer,
            true,
            true,
        )
        .await
        .expect("first login");
    let err = store
        .upsert_oidc_user(
            org,
            issuer,
            "sub-2",
            Some("Alice@test.local"),
            None,
            UserRole::Viewer,
            true,
            true,
        )
        .await
        .expect_err("second subject must be refused");
    assert!(matches!(err, StoreError::Conflict(_)), "{err}");

    let unchanged = store
        .get_user_by_email(org, "alice@test.local")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.id, first.0.id);
    assert_eq!(unchanged.oidc_subject.as_deref(), Some("sub-1"));
    assert!(store
        .get_user_by_oidc(issuer, "sub-2")
        .await
        .unwrap()
        .is_none());

    // The original identity still resolves to the same user.
    let again = store
        .upsert_oidc_user(
            org,
            issuer,
            "sub-1",
            None,
            None,
            UserRole::Viewer,
            true,
            true,
        )
        .await
        .unwrap();
    assert_eq!(again.0.id, first.0.id);
}

#[tokio::test]
async fn invited_user_is_linked_on_first_login() {
    let Some(store) = test_store().await else {
        return;
    };
    let org = seed_org(&store).await;
    let issuer = issuer();
    let issuer = issuer.as_str();
    let invited = store
        .ensure_user(org, "invitee@test.local", "Invitee", UserRole::Operator)
        .await
        .unwrap();
    assert!(invited.oidc_subject.is_none());
    let linked = store
        .upsert_oidc_user(
            org,
            issuer,
            "sub-invitee",
            Some("invitee@test.local"),
            None,
            UserRole::Viewer,
            true,
            true,
        )
        .await
        .expect("invited user links");
    assert_eq!(linked.0.id, invited.id);
    assert_eq!(linked.0.oidc_subject.as_deref(), Some("sub-invitee"));
    assert_eq!(linked.0.role, "operator");
    assert_eq!(linked.1, OidcWrite::Linked);
}

/// Somebody added without a name is listed by email until they sign in; a name an
/// administrator gave stays.
#[tokio::test]
async fn linking_takes_the_name_only_when_none_was_given() {
    let Some(store) = test_store().await else {
        return;
    };
    let org = seed_org(&store).await;
    let issuer = issuer();
    for (email, given, expected) in [
        ("plain@test.local", "plain@test.local", "From Token"),
        ("named@test.local", "Given Name", "Given Name"),
    ] {
        store
            .ensure_user(org, email, given, UserRole::Viewer)
            .await
            .unwrap();
        let (user, _) = store
            .upsert_oidc_user(
                org,
                &issuer,
                email,
                Some(email),
                Some("From Token"),
                UserRole::Viewer,
                true,
                false,
            )
            .await
            .unwrap();
        assert_eq!(user.display_name, expected);
    }
    // Without the right to create, an email nobody has leaves no row.
    let err = store
        .upsert_oidc_user(
            org,
            &issuer,
            "stranger",
            Some("stranger@test.local"),
            None,
            UserRole::Viewer,
            true,
            false,
        )
        .await
        .expect_err("nobody was added");
    assert!(matches!(err, StoreError::NotFound(_)), "{err}");
    let row = store.get_user_by_email(org, "stranger@test.local").await;
    assert!(row.unwrap().is_none());
}

#[tokio::test]
async fn disallowed_email_link_does_not_bind_invited_user() {
    let Some(store) = test_store().await else {
        return;
    };
    let org = seed_org(&store).await;
    let issuer = issuer();
    let issuer = issuer.as_str();
    let invited = store
        .ensure_user(org, "pending@test.local", "Pending", UserRole::Admin)
        .await
        .unwrap();
    let err = store
        .upsert_oidc_user(
            org,
            issuer,
            "sub-attacker",
            Some("pending@test.local"),
            None,
            UserRole::Viewer,
            false,
            true,
        )
        .await
        .expect_err("unverified email must not link");
    assert!(matches!(err, StoreError::Conflict(_)), "{err}");
    let after = store.get_user(org, invited.id).await.unwrap();
    assert!(after.oidc_subject.is_none());
}

#[tokio::test]
async fn concurrent_first_login_resolves_to_the_same_user() {
    let Some(store) = test_store().await else {
        return;
    };
    let org = seed_org(&store).await;
    let issuer = issuer();
    let issuer = issuer.as_str();
    let login = |store: Store| async move {
        store
            .upsert_oidc_user(
                org,
                issuer,
                "sub-race",
                Some("race@test.local"),
                None,
                UserRole::Viewer,
                true,
                true,
            )
            .await
    };
    let (a, b) = tokio::join!(login(store.clone()), login(store.clone()));
    assert_eq!(a.expect("first").0.id, b.expect("second").0.id);
    // Many at once, several times: every order of the two lookups and the insert of
    // one login against another's ends with the same user and no conflict.
    for round in 0..20 {
        let subject = format!("sub-race-{round}");
        let email = format!("race-{round}@test.local");
        let logins = (0..6).map(|_| {
            let (store, subject, email) = (store.clone(), subject.clone(), email.clone());
            let issuer = issuer.to_owned();
            async move {
                store
                    .upsert_oidc_user(
                        org,
                        &issuer,
                        &subject,
                        Some(&email),
                        None,
                        UserRole::Viewer,
                        true,
                        true,
                    )
                    .await
            }
        });
        let mut ids = Vec::new();
        for login in logins.map(tokio::spawn).collect::<Vec<_>>() {
            ids.push(
                login
                    .await
                    .unwrap()
                    .unwrap_or_else(|e| panic!("round {round}: {e}"))
                    .0
                    .id,
            );
        }
        ids.dedup();
        assert_eq!(ids.len(), 1, "round {round}");
    }
}

/// Users created after migration 0032 used to stay outside the Default access team, so
/// with team isolation they could not see Default-owned resources.
#[tokio::test]
async fn new_users_join_the_default_access_team() {
    let Some(store) = test_store().await else {
        return;
    };
    let org = seed_org(&store).await;
    let default_team = store
        .ensure_default_access_team(org)
        .await
        .expect("team")
        .id;
    let viewer = store
        .upsert_oidc_user(
            org,
            &issuer(),
            "sub-member",
            Some("member@test.local"),
            None,
            UserRole::Viewer,
            true,
            true,
        )
        .await
        .expect("login");
    let admin = store
        .create_user(org, "admin@test.local", "Admin", UserRole::Admin)
        .await
        .expect("admin");
    let roles = |user| {
        let store = store.clone();
        async move { store.list_user_team_roles(org, user).await.expect("roles") }
    };
    assert_eq!(
        roles(viewer.0.id).await,
        vec![(default_team, "member".to_string())]
    );
    assert_eq!(
        roles(admin.id).await,
        vec![(default_team, "lead".to_string())]
    );
}
