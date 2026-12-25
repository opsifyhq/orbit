//! ORBIT control-plane HTTP API.
//!
//! The API is a thin, well-typed layer over `orbit-store` and the event bus. It never
//! executes agent tasks; executions are queued durably and dispatched by `orbit-worker`.

pub mod access;
pub mod audit;
pub mod auth;
pub mod background;
pub mod bootstrap;
pub mod broker_only;
pub mod changes;
pub mod config;
pub mod connectors;
pub mod decision;
pub mod delivery_result;
pub mod demo;
pub mod dispatcher;
pub mod docs;
pub mod dto;
pub mod error;
pub mod extract;
pub mod github_delivery;
pub mod gitlab_delivery;
pub mod gitlab_intent;
mod gitlab_profile;
pub mod handlers;
pub mod images;
pub mod issue_sync;
pub mod launches;
pub mod memory;
pub mod metrics;
pub mod model_client;
pub mod openapi;
pub mod output_delivery;
pub mod paging;
pub mod patch;
pub mod preflight;
pub mod rate_limit;
pub mod recovery;
pub mod request_id;
pub mod responsibilities;
pub mod routes;
pub mod self_learning;
pub mod smtp_output;
pub mod state;
pub mod supervisor;
pub mod team_outcomes;
pub mod team_runs;
pub mod team_workflow;
pub mod telemetry;
#[cfg(test)]
mod test_server;
pub mod work_runs;
pub mod work_sources;
pub mod worker_auth;
pub mod worker_tokens;

pub use bootstrap::{initialize, Initialized};
pub use config::ApiConfig;
pub use routes::{build_metrics_router, build_router};
pub use state::{AppState, DevIdentity, MetricsAccess};
