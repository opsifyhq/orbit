//! The test application: its state, licence, event bus and the locks that keep
//! process-wide passes and settings of one test away from another.

use crate::*;

/// Event bus whose health can be flipped to simulate a NATS outage.
pub(crate) struct SwitchableBus {
    pub(crate) inner: MemoryEventBus,
    pub(crate) healthy: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl orbit_events::EventBus for SwitchableBus {
    fn driver(&self) -> &'static str {
        "memory"
    }
    async fn publish(&self, event: orbit_contracts::OrbitEvent) -> Result<(), EventBusError> {
        self.health().await?;
        self.inner.publish(event).await
    }
    async fn subscribe(
        &self,
        filter: orbit_contracts::SubjectFilter,
    ) -> Result<orbit_events::EventStream, EventBusError> {
        self.health().await?;
        self.inner.subscribe(filter).await
    }
    async fn health(&self) -> Result<(), EventBusError> {
        if self.healthy.load(std::sync::atomic::Ordering::SeqCst) {
            Ok(())
        } else {
            Err(EventBusError::Unavailable("simulated outage".into()))
        }
    }
}

pub(crate) struct TestApp {
    pub(crate) bus_healthy: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) shutdown: tokio_util::sync::CancellationToken,
    pub(crate) router: axum::Router,
    pub(crate) state: AppState,
    pub(crate) store: Store,
    pub(crate) org_id: Uuid,
    pub(crate) agent_id: Uuid,
}

pub(crate) async fn test_app(allow_anonymous: bool) -> Option<TestApp> {
    test_app_with_license(allow_anonymous, None).await
}

/// The outcome pass for this test's organization only. The pass of the running
/// service replays every pending run in the database; a test that ran that one
/// would replay the runs of the tests beside it, and they would find their own
/// replay already taken.
pub(crate) async fn reconcile_own_outcomes(app: &TestApp) -> anyhow::Result<()> {
    // An outcome that failed is due again after a minute; a test does not wait for that.
    sqlx::query(
        "UPDATE team_runs SET outcome_due_at = now() WHERE org_id = $1 AND outcome_due_at > now()",
    )
    .bind(app.org_id)
    .execute(app.store.pool())
    .await?;
    orbit_api::team_runs::reconcile_team_outcomes_in(&app.state, Some(app.org_id)).await
}

/// A test app whose outbound policy exempts 127.0.0.1, for tests that talk to a mock server
/// on loopback. The policy lives in this app's state only, so other tests keep the
/// default policy that refuses loopback (#445).
pub(crate) async fn test_app_allowing_loopback() -> Option<TestApp> {
    let mut app = test_app(true).await?;
    app.state.outbound = orbit_security::OutboundPolicy::new(true, "127.0.0.1");
    // The router keeps its own clone of the state, so rebuild it.
    app.router = build_router(app.state.clone());
    Some(app)
}

pub(crate) async fn test_app_with_license(
    allow_anonymous: bool,
    license: Option<LicenseStatus>,
) -> Option<TestApp> {
    let url = orbit_store::test_database_url()?;
    let key = base64::engine::general_purpose::STANDARD.encode([9u8; 32]);
    let cipher = Arc::new(SecretCipher::from_base64_key(&key).unwrap());
    let store = Store::connect(&url, 5)
        .await
        .expect("connect")
        .with_cipher(cipher);
    store.migrate().await.expect("migrate");

    let slug = format!("api-test-{}", Uuid::now_v7());
    let org = store
        .create_organization(&slug, "API Test", orbit_domain::OrganizationMode::Personal)
        .await
        .unwrap();
    let user = store
        .ensure_user(org.id, "api@test.local", "API Test", UserRole::Owner)
        .await
        .unwrap();

    // Seed one connector so connection endpoints work.
    for manifest in orbit_api::connectors::builtin_manifests() {
        store.upsert_connector_manifest(&manifest).await.unwrap();
    }
    store
        .upsert_harness_descriptor(
            &HarnessRegistry::builtin()
                .descriptors()
                .into_iter()
                .find(|d| d.kind == orbit_domain::HarnessKind::Mock)
                .unwrap(),
        )
        .await
        .unwrap();

    let auth_config = AuthConfig {
        mode: AuthMode::Dev,
        dev: DevAuthConfig {
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            role: UserRole::Owner,
            allow_anonymous: true,
            dev_token: "test-token".into(),
        },
        oidc: None,
        allow_api_tokens: true,
    };

    let bus_healthy = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shutdown = tokio_util::sync::CancellationToken::new();
    let bus = Arc::new(SwitchableBus {
        inner: MemoryEventBus::new(128),
        healthy: bus_healthy.clone(),
    });
    let state = AppState {
        store: store.clone(),
        bus,
        registry: Arc::new(HarnessRegistry::builtin()),
        auth: Arc::new(auth_config),
        jwt: None,
        default_org_id: org.id,
        dev_identity: Some(Arc::new(DevIdentity {
            user_id: user.id,
            org_id: org.id,
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            role: UserRole::Owner,
        })),
        environment: "test".into(),
        events_driver: "memory".into(),
        public_base_url: "http://localhost".into(),
        metrics: Arc::new(orbit_api::metrics::Metrics::new()),
        metrics_access: orbit_api::MetricsAccess::default(),
        max_body_bytes: 2 * 1024 * 1024,
        rate_limiter: Arc::new(RateLimiter::new(DEFAULT_ANON_RATE_LIMIT_PER_MINUTE)),
        cors_origins: vec!["*".into()],
        launcher_url: None,
        launcher_token: None,
        launcher_target: None,
        worker_api_url: "http://localhost:8080".into(),
        ca_secret_name: None,
        ca_secret_key: "ca-bundle.crt".into(),
        archive_after_days: None,
        output_delivery_retention_days: None,
        access_recheck: std::time::Duration::from_secs(1),
        shutdown: shutdown.clone(),
        // The default policy: loopback is refused. Tests that talk to a local mock opt in
        // with `test_app_allowing_loopback` instead of changing the process environment (#445).
        outbound: orbit_security::OutboundPolicy::default(),
        license: license.map(LicenseHandle::from_status).unwrap_or_else(|| {
            orbit_security::LicenseHandle::load(orbit_security::LicenseSource {
                token: None,
                file: None,
            })
        }),
    };
    // In this test harness anonymous is controlled by auth_config.dev.allow_anonymous;
    // rebuild the config accordingly for the negative auth test.
    let mut state = state;
    let mut auth = (*state.auth).clone();
    auth.dev.allow_anonymous = allow_anonymous;
    state.auth = Arc::new(auth);

    let created = create_demo_agent(&store, org.id, user.id).await;
    Some(TestApp {
        bus_healthy,
        shutdown,
        router: build_router(state.clone()),
        state,
        store,
        org_id: org.id,
        agent_id: created,
    })
}

pub(crate) fn licensed(features: &[&str], limits: Value) -> LicenseStatus {
    let now = Utc::now();
    let features: Vec<String> = features.iter().map(|value| value.to_string()).collect();
    let available_features = features
        .iter()
        .filter(|feature| {
            !orbit_security::RESERVED_FEATURES
                .iter()
                .any(|reserved| reserved == feature)
        })
        .cloned()
        .collect();
    LicenseStatus {
        tier: "enterprise".into(),
        customer: Some("Test customer".into()),
        plan: Some("enterprise".into()),
        license_id: Some("lic_test".into()),
        org_slug: None,
        features,
        available_features,
        limits: serde_json::from_value(limits).unwrap(),
        issued_at: Some(now - Duration::days(1)),
        expires_at: Some(now + Duration::days(30)),
        days_remaining: Some(30),
        grace: false,
        grace_ends_at: Some(now + Duration::days(60)),
        valid: true,
        trial: false,
        error: None,
    }
}

/// `runtime_tick` advances every runtime in the shared test database, so tests that tick
/// (or interleave with a tick) run one at a time.
pub(crate) static RUNTIME_TICK_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// License tests derive a limit from an installation-wide count; tests that lower that
/// count (archiving agents, ending worker launches) must not run in between.
pub(crate) static AGENT_COUNT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) static WORKER_LAUNCH_COUNT_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// The approval policy is a platform-wide setting. The test that turns four-eyes on
/// holds the write lock; a test that decides an approval as the person who started the
/// run takes `approvals_without_four_eyes`, or it is refused while the other runs.
pub(crate) static APPROVAL_SETTINGS_LOCK: tokio::sync::RwLock<()> =
    tokio::sync::RwLock::const_new(());

pub(crate) static APPROVAL_POLICY_RESET: tokio::sync::OnceCell<()> =
    tokio::sync::OnceCell::const_new();

/// Whether work that requires its stored report is started is a platform-wide setting
/// (#740). The test that turns it on holds the write lock and turns it off before it
/// lets go; a test that expects such work to be refused holds the read lock.
pub(crate) static WORK_SETTINGS_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

pub(crate) static WORK_SETTINGS_RESET: tokio::sync::OnceCell<()> =
    tokio::sync::OnceCell::const_new();

/// Work that requires its stored report is not started until the guard is dropped. The
/// setting is removed once per process, in case an earlier run ended with it on.
pub(crate) async fn without_stored_reports(
    app: &TestApp,
) -> tokio::sync::RwLockReadGuard<'static, ()> {
    WORK_SETTINGS_RESET
        .get_or_init(|| async {
            let _changing = WORK_SETTINGS_LOCK.write().await;
            remove_work_settings(app).await;
        })
        .await;
    WORK_SETTINGS_LOCK.read().await
}

pub(crate) async fn remove_work_settings(app: &TestApp) {
    sqlx::query("DELETE FROM platform_settings WHERE key = 'work'")
        .execute(app.store.pool())
        .await
        .unwrap();
}

/// Four-eyes off, and held off until the guard is dropped. Tests that take this run
/// side by side. The policy is reset once per process, in case an earlier run ended
/// with it on; the test that turns it on turns it off again before it lets go.
pub(crate) async fn approvals_without_four_eyes(
    app: &TestApp,
) -> tokio::sync::RwLockReadGuard<'static, ()> {
    APPROVAL_POLICY_RESET
        .get_or_init(|| async {
            let _changing = APPROVAL_SETTINGS_LOCK.write().await;
            reset_approval_policy(app).await;
        })
        .await;
    APPROVAL_SETTINGS_LOCK.read().await
}

pub(crate) async fn reset_approval_policy(app: &TestApp) {
    app.store
        .set_platform_setting(
            "approvals",
            &json!({ "approvalsRequireDifferentApprover": false }),
            None,
        )
        .await
        .unwrap();
}

pub(crate) async fn licensed_test_app() -> Option<TestApp> {
    // The licence is installed as a verified status: signing a token here would need a
    // test key in ORBIT_LICENSE_PUBLIC_KEYS, which is process-wide state (#445).
    test_app_with_license(true, Some(licensed(&["custom_roles", "teams"], json!({})))).await
}
