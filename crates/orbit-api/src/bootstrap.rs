use anyhow::Context;
use serde_json::json;
use uuid::Uuid;

use orbit_domain::HarnessKind;
use orbit_harness::HarnessRegistry;
use orbit_security::AuthMode;
use orbit_store::Store;

use crate::config::ApiConfig;
use crate::state::DevIdentity;

pub struct Initialized {
    pub default_org_id: Uuid,
    pub dev_identity: Option<DevIdentity>,
}

/// Migrate, seed identity, harness catalog, connectors and (optionally) demo content.
pub async fn initialize(
    store: &Store,
    registry: &HarnessRegistry,
    config: &ApiConfig,
) -> anyhow::Result<Initialized> {
    if config.auto_migrate {
        store.migrate().await.context("database migration")?;
    }

    let organization = match store.first_organization().await? {
        Some(org) => org,
        None => {
            let created = store
                .create_organization(
                    &config.default_org_slug,
                    &config.default_org_name,
                    orbit_domain::OrganizationMode::Personal,
                )
                .await;
            match created {
                Ok(org) => {
                    tracing::info!(org_id = %org.id, slug = %org.slug, "created default organization");
                    org
                }
                // Another replica that starts at the same time was first.
                Err(orbit_store::StoreError::Conflict(message)) => store
                    .first_organization()
                    .await?
                    .with_context(|| format!("create the default organization: {message}"))?,
                Err(error) => return Err(error.into()),
            }
        }
    };

    let dev_identity = match config.auth.mode {
        AuthMode::Dev => {
            // Bootstrap identity is intentionally exempt from seat limits: without an
            // owner there is nobody to install a license. Runtime user creation is gated
            // in auth::resolve_oidc with the installation-wide seat check.
            let user = store
                .ensure_user(
                    organization.id,
                    &config.auth.dev.email,
                    &config.auth.dev.display_name,
                    config.auth.dev.role,
                )
                .await?;
            Some(DevIdentity {
                user_id: user.id,
                org_id: organization.id,
                email: user.email.clone(),
                display_name: user.display_name.clone(),
                role: config.auth.dev.role,
            })
        }
        AuthMode::Oidc => None,
    };

    // Harness catalog is derived from the adapter registry; the DB stores enablement,
    // capabilities and per-org overrides.
    for descriptor in registry.descriptors() {
        if let Err(err) = store.upsert_harness_descriptor(&descriptor).await {
            tracing::warn!(error = %err, harness = %descriptor.kind, "failed to seed harness descriptor");
        }
    }
    for manifest in crate::connectors::builtin_manifests() {
        if let Err(err) = store.upsert_connector_manifest(&manifest).await {
            tracing::warn!(error = %err, connector = %manifest.slug, "failed to seed connector manifest");
        }
    }

    if config.seed_demo {
        if let Err(err) = crate::demo::seed(store, organization.id).await {
            tracing::warn!(error = %err, "demo seed failed (continuing)");
        }
    }

    if config.seed_worker_profile && config.launcher_url.is_some() {
        // Where this installation's launcher can start it (#950).
        let target = config.launcher_target.as_deref().unwrap_or("kubernetes");
        if let Err(err) =
            seed_worker_profile(store, organization.id, target, &config.image_tag).await
        {
            tracing::warn!(error = %err, "worker setup seed failed (continuing)");
        }
    }

    Ok(Initialized {
        default_org_id: organization.id,
        dev_identity,
    })
}

/// Seed one launchable profile so the launcher path works on a fresh install.
///
/// Only when a launcher is configured: without one, workers are run from the worker
/// profile bootstrap output (Docker/Compose) or a fixed Deployment, and a Kubernetes
/// profile would be misleading.
pub async fn seed_worker_profile(
    store: &Store,
    org_id: Uuid,
    target: &str,
    image_tag: &str,
) -> anyhow::Result<()> {
    if !store.list_worker_profiles(org_id, None).await?.is_empty() {
        return Ok(());
    }

    let harness = HarnessKind::Mock;
    let image = crate::images::default_image(harness);
    let profile = store
        .create_worker_profile(
            org_id,
            None,
            "Platform worker (mock)",
            harness.as_str(),
            target,
            "process",
            &image,
            image_tag,
            "all",
            &[],
            None,
            &json!({}),
            // Inline env mappings are a list; an object here broke clients reading it.
            &json!([]),
            &json!({}),
            false,
            false,
            false,
            false,
            &json!({}),
        )
        .await?;
    tracing::info!(
        profile_id = %profile.id,
        image = %image,
        tag = %image_tag,
        "seeded default worker setup"
    );
    Ok(())
}
