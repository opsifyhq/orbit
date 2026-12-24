//! The real control plane in this process, for tests that run workers against it.

use std::sync::Arc;

use orbit_domain::UserRole;
use orbit_store::{Organization, Store, User};

/// Serve the API on a free port until `shutdown`. Called twice with one database, it is
/// two replicas.
pub async fn serve(
    store: Store,
    org: &Organization,
    user: &User,
    shutdown: tokio_util::sync::CancellationToken,
) -> String {
    let state = orbit_api::AppState {
        store,
        bus: Arc::new(orbit_events::MemoryEventBus::new(16)),
        registry: Arc::new(orbit_harness::HarnessRegistry::builtin()),
        auth: Arc::new(orbit_security::AuthConfig {
            mode: orbit_security::AuthMode::Dev,
            dev: orbit_security::DevAuthConfig {
                email: user.email.clone(),
                display_name: user.display_name.clone(),
                org_slug: org.slug.clone(),
                org_name: org.name.clone(),
                role: UserRole::Owner,
                allow_anonymous: false,
                dev_token: "failover-dev-token".into(),
            },
            oidc: None,
            allow_api_tokens: true,
        }),
        jwt: None,
        default_org_id: org.id,
        dev_identity: Some(Arc::new(orbit_api::DevIdentity {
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
        rate_limiter: Arc::new(orbit_api::rate_limit::RateLimiter::new(
            orbit_api::config::DEFAULT_ANON_RATE_LIMIT_PER_MINUTE,
        )),
        cors_origins: vec!["*".into()],
        launcher_url: None,
        launcher_token: None,
        launcher_target: None,
        worker_api_url: "http://localhost:8080".into(),
        ca_secret_name: None,
        ca_secret_key: "ca-bundle.crt".into(),
        archive_after_days: None,
        output_delivery_retention_days: None,
        shutdown: shutdown.clone(),
        outbound: orbit_security::OutboundPolicy::default(),
        license: orbit_security::LicenseHandle::load(orbit_security::LicenseSource {
            token: None,
            file: None,
        }),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let router = orbit_api::build_router(state);
    let stop = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async move { stop.cancelled().await })
        .await;
    });
    base_url
}
