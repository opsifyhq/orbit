use std::{net::SocketAddr, sync::Arc};

use axum::body::Body;

use axum::extract::ConnectInfo;

use axum::http::{Request, StatusCode};

use base64::Engine;

use chrono::{Duration, Utc};

use http_body_util::BodyExt;

use orbit_api::{
    build_router, config::DEFAULT_ANON_RATE_LIMIT_PER_MINUTE, rate_limit::RateLimiter, AppState,
    DevIdentity,
};

use orbit_domain::UserRole;

use orbit_events::{EventBusError, MemoryEventBus};

use orbit_harness::HarnessRegistry;

use orbit_security::{
    AuthConfig, AuthMode, DevAuthConfig, LicenseHandle, LicenseStatus, SecretCipher,
};

use orbit_store::Store;

use serde_json::{json, Value};

use tower::ServiceExt;

use uuid::Uuid;

// Fixtures by what they stand in for: the app, HTTP requests, PostgreSQL rows,
// the two code hosts and the work a test starts.
#[path = "api_integration/fixtures/mod.rs"]
mod fixtures;
use fixtures::*;

// Tests by area. Each module sees the fixtures and the imports of this file
// through `use super::*`. A new test goes into the module of its area; a new area
// gets a module here, not a test binary of its own.
#[path = "api_integration/a2a_versions.rs"]
mod a2a_versions;
#[path = "api_integration/agents_executions.rs"]
mod agents_executions;

#[path = "api_integration/artifacts.rs"]
mod artifacts;
#[path = "api_integration/auto_mode.rs"]
mod auto_mode;
#[path = "api_integration/caller_answers.rs"]
mod caller_answers;
#[path = "api_integration/composer_self_learning.rs"]
mod composer_self_learning;
#[path = "api_integration/demo_data.rs"]
mod demo_data;
#[path = "api_integration/memory.rs"]
mod memory;

#[path = "api_integration/catalog_permissions.rs"]
mod catalog_permissions;

#[path = "api_integration/http_surface.rs"]
mod http_surface;

#[path = "api_integration/responsibilities.rs"]
mod responsibilities;

#[path = "api_integration/licence_limits.rs"]
mod licence_limits;

#[path = "api_integration/metrics.rs"]
mod metrics;

#[path = "api_integration/output_delivery.rs"]
mod output_delivery;

#[path = "api_integration/teams_workflows.rs"]
mod teams_workflows;

#[path = "api_integration/queue_delivery.rs"]
mod queue_delivery;

#[path = "api_integration/worker_approvals.rs"]
mod worker_approvals;
#[path = "api_integration/worker_intake.rs"]
mod worker_intake;

#[path = "api_integration/work_runs.rs"]
mod work_runs;
