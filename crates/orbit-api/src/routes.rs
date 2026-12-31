use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderValue, Method};
use axum::middleware;
use axum::routing::{delete, get, patch, post};
use axum::Router;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use crate::handlers;
use crate::openapi::ApiDoc;
use crate::state::AppState;

pub fn build_router(state: AppState) -> Router {
    let cors = build_cors(&state);

    let protected = Router::new()
        .route(
            "/api/v1/github-preview",
            post(handlers::github_preview::preview),
        )
        .route("/api/v1/docs", get(handlers::docs::index))
        .route("/api/v1/docs/{*path}", get(handlers::docs::get_doc))
        .route("/api/v1/me", get(handlers::account::me))
        .route(
            "/api/v1/organizations/current",
            get(handlers::account::current_organization),
        )
        .route(
            "/api/v1/users",
            get(handlers::account::list_users).post(handlers::account::create_user),
        )
        .route(
            "/api/v1/users/{user_id}",
            patch(handlers::account::update_user_role),
        )
        .route(
            "/api/v1/users/{user_id}/deactivate",
            post(handlers::account::deactivate_user),
        )
        .route(
            "/api/v1/users/{user_id}/reactivate",
            post(handlers::account::reactivate_user),
        )
        .route(
            "/api/v1/api-tokens",
            get(handlers::account::list_api_tokens).post(handlers::account::create_api_token),
        )
        .route(
            "/api/v1/api-tokens/{token_id}",
            delete(handlers::account::revoke_api_token),
        )
        .route(
            "/api/v1/audit-logs",
            get(handlers::account::list_audit_logs),
        )
        .route(
            "/api/v1/agents",
            get(handlers::agents::list_agents).post(handlers::agents::create_agent),
        )
        .route("/api/v1/agents/counts", get(handlers::agents::count_agents))
        .route(
            "/api/v1/agents/bulk/activate",
            post(handlers::bulk_lifecycle::bulk_activate_agents),
        )
        .route(
            "/api/v1/agents/bulk/archive",
            post(handlers::bulk_lifecycle::bulk_archive_agents),
        )
        .route(
            "/api/v1/agents/bulk/delete",
            post(handlers::bulk_lifecycle::bulk_delete_agents),
        )
        .route(
            "/api/v1/agents/{agent_id}",
            get(handlers::agents::get_agent)
                .patch(handlers::agents::update_agent)
                .delete(handlers::agents::delete_agent),
        )
        .route(
            "/api/v1/agents/{agent_id}/memory",
            get(handlers::memory::list_memory)
                .post(handlers::memory::create_memory)
                .delete(handlers::memory::clear_memory),
        )
        .route(
            "/api/v1/agents/{agent_id}/memory/{memory_id}",
            patch(handlers::memory::update_memory).delete(handlers::memory::delete_memory),
        )
        .route(
            "/api/v1/agents/{agent_id}/a2a",
            post(handlers::a2a::publish_agent),
        )
        .route(
            "/api/v1/agents/{agent_id}/activate",
            post(handlers::agents::activate_agent),
        )
        .route(
            "/api/v1/agents/{agent_id}/delete-impact",
            get(handlers::agents::agent_delete_impact),
        )
        .route(
            "/api/v1/agents/{agent_id}/pause",
            post(handlers::agents::pause_agent),
        )
        .route(
            "/api/v1/agents/{agent_id}/versions",
            get(handlers::agents::list_versions),
        )
        .route(
            "/api/v1/agents/{agent_id}/versions/compare",
            get(handlers::agents::compare_versions),
        )
        .route(
            "/api/v1/agents/{agent_id}/versions/{version}/restore",
            post(handlers::agents::restore_version),
        )
        .route(
            "/api/v1/agents/{agent_id}/proposals",
            post(handlers::changes::propose_agent_change),
        )
        .route(
            "/api/v1/change-proposals",
            get(handlers::changes::list_change_proposals),
        )
        .route(
            "/api/v1/change-proposals/{proposal_id}",
            get(handlers::changes::get_change_proposal),
        )
        .route(
            "/api/v1/change-proposals/{proposal_id}/approve",
            post(handlers::changes::approve_change_proposal),
        )
        .route(
            "/api/v1/change-proposals/{proposal_id}/reject",
            post(handlers::changes::reject_change_proposal),
        )
        .route(
            "/api/v1/change-proposals/{proposal_id}/withdraw",
            post(handlers::changes::withdraw_change_proposal),
        )
        .route(
            "/api/v1/agents/{agent_id}/export",
            get(handlers::agents::export_agent),
        )
        .route(
            "/api/v1/agents/{agent_id}/runtime",
            get(handlers::runtime::get).post(handlers::runtime::start),
        )
        .route(
            "/api/v1/agents/{agent_id}/runtime/stop",
            post(handlers::runtime::stop),
        )
        .route(
            "/api/v1/agents/{agent_id}/runtime/restart",
            post(handlers::runtime::restart),
        )
        .route(
            "/api/v1/agents/{agent_id}/executions",
            get(handlers::executions::list_agent_executions)
                .post(handlers::executions::execute_agent),
        )
        .route(
            "/api/v1/executions",
            get(handlers::executions::list_executions),
        )
        .route(
            "/api/v1/executions/{execution_id}",
            get(handlers::executions::get_execution),
        )
        .route(
            "/api/v1/executions/{execution_id}/manifests",
            get(handlers::executions::manifests),
        )
        .route(
            "/api/v1/executions/{execution_id}/artifacts",
            get(handlers::artifacts::list_execution_artifacts),
        )
        .route(
            "/api/v1/artifacts/{artifact_id}",
            get(handlers::artifacts::get_artifact),
        )
        .route(
            "/api/v1/artifacts/{artifact_id}/accept-report",
            post(handlers::artifacts::accept_report),
        )
        .route(
            "/api/v1/artifacts/{artifact_id}/revoke",
            post(handlers::artifacts::revoke_artifact),
        )
        .route(
            "/api/v1/executions/{execution_id}/events",
            get(handlers::executions::list_execution_events),
        )
        .route(
            "/api/v1/executions/{execution_id}/events/stream",
            get(handlers::executions::stream_execution_events),
        )
        .route(
            "/api/v1/executions/{execution_id}/cancel",
            post(handlers::executions::cancel_execution),
        )
        .route(
            "/api/v1/executions/{execution_id}/rerun",
            post(handlers::executions::rerun_execution),
        )
        .route(
            "/api/v1/agent-teams",
            get(handlers::teams::list_teams).post(handlers::teams::create_team),
        )
        .route(
            "/api/v1/agent-teams/{team_id}",
            get(handlers::teams::get_team)
                .patch(handlers::teams::update_team)
                .delete(handlers::teams::delete_team),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/a2a",
            post(handlers::a2a::publish_team),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/runs",
            get(handlers::teams::list_team_runs).post(handlers::teams::create_run),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue",
            get(handlers::team_queue::list).post(handlers::team_queue::enqueue),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/run",
            post(handlers::team_queue::run_item),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/retry",
            post(handlers::team_queue::retry),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/requeue",
            post(handlers::team_queue::requeue),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/claim",
            post(handlers::team_queue::resolve_claim),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/readiness",
            get(handlers::readiness::get_readiness),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery",
            get(crate::recovery::get_recovery),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery/refresh",
            post(crate::recovery::refresh_recovery),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/recovery/resolve",
            post(crate::recovery::resolve_recovery),
        )
        .route(
            "/api/v1/team-runs/{run_id}/recovery/resolve",
            post(crate::recovery::resolve_run),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/cancel",
            post(handlers::team_queue::cancel),
        )
        .route(
            "/api/v1/agent-teams/{team_id}/queue/{item_id}/verdict",
            post(handlers::measures::record_verdict),
        )
        .route(
            "/api/v1/task-measures",
            get(handlers::measures::task_measures),
        )
        .route(
            "/api/v1/model-prices",
            get(handlers::measures::list_prices).post(handlers::measures::add_prices),
        )
        .route("/api/v1/team-runs", get(handlers::teams::list_runs))
        .route("/api/v1/team-runs/{run_id}", get(handlers::teams::get_run))
        .route(
            "/api/v1/team-runs/{run_id}/delivery",
            get(handlers::teams::get_run_delivery),
        )
        .route(
            "/api/v1/team-runs/{run_id}/delivery/verify",
            post(handlers::teams::verify_run_delivery),
        )
        .route(
            "/api/v1/team-runs/{run_id}/issue-sync",
            get(handlers::teams::get_run_issue_sync),
        )
        .route(
            "/api/v1/team-runs/{run_id}/issue-sync/retry",
            post(handlers::teams::retry_run_issue_sync),
        )
        .route(
            "/api/v1/team-runs/{run_id}/cancel",
            post(handlers::teams::cancel_run),
        )
        .route(
            "/api/v1/team-runs/{run_id}/steps/{step_id}/outcome",
            post(handlers::teams::choose_step_outcome),
        )
        .route(
            "/api/v1/team-runs/{run_id}/steps/{step_id}/retry",
            post(handlers::teams::retry_step),
        )
        .route(
            "/api/v1/team-runs/{run_id}/rerun",
            post(handlers::teams::rerun_run),
        )
        .route("/api/v1/harnesses", get(handlers::catalog::list_harnesses))
        .route("/api/v1/workers", get(handlers::catalog::list_workers))
        .route(
            "/api/v1/worker-tools",
            get(handlers::catalog::list_worker_tools),
        )
        .route(
            "/api/v1/skills",
            get(handlers::skills::list_skills).post(handlers::skills::create_skill),
        )
        .route(
            "/api/v1/skills/bulk/delete",
            post(handlers::bulk_lifecycle::bulk_delete_skills),
        )
        .route(
            "/api/v1/skills/{skill_id}",
            get(handlers::skills::get_skill)
                .patch(handlers::skills::update_skill)
                .delete(handlers::skills::delete_skill),
        )
        .route(
            "/api/v1/skills/{skill_id}/versions",
            get(handlers::changes::list_skill_versions),
        )
        .route(
            "/api/v1/skills/{skill_id}/versions/compare",
            get(handlers::changes::compare_skill_versions),
        )
        .route(
            "/api/v1/skills/{skill_id}/versions/{version}",
            get(handlers::changes::get_skill_version),
        )
        .route(
            "/api/v1/skills/{skill_id}/versions/{version}/restore",
            post(handlers::changes::restore_skill_version),
        )
        .route(
            "/api/v1/skills/{skill_id}/proposals",
            post(handlers::changes::propose_skill_change),
        )
        .route(
            "/api/v1/worker-profiles",
            get(handlers::worker_profiles::list_profiles)
                .post(handlers::worker_profiles::create_profile),
        )
        .route(
            "/api/v1/worker-profiles/auth-secrets",
            get(handlers::worker_profiles::auth_secrets),
        )
        .route(
            "/api/v1/worker-profiles/{profile_id}",
            get(handlers::worker_profiles::get_profile)
                .patch(handlers::worker_profiles::update_profile)
                .delete(handlers::worker_profiles::delete_profile),
        )
        .route(
            "/api/v1/worker-profiles/{profile_id}/enable",
            post(handlers::worker_profiles::enable_profile),
        )
        .route(
            "/api/v1/worker-profiles/{profile_id}/disable",
            post(handlers::worker_profiles::disable_profile),
        )
        .route(
            "/api/v1/worker-profiles/{profile_id}/bootstrap",
            post(handlers::worker_profiles::bootstrap),
        )
        .route(
            "/api/v1/worker-profiles/{profile_id}/token",
            post(handlers::worker_profiles::rotate_token),
        )
        .route(
            "/api/v1/worker-profiles/{profile_id}/launch",
            post(handlers::worker_launches::launch_profile),
        )
        .route(
            "/api/v1/worker-launches",
            get(handlers::worker_launches::list_launches),
        )
        .route(
            "/api/v1/worker-launches/{launch_id}",
            get(handlers::worker_launches::get_launch)
                .delete(handlers::worker_launches::delete_launch),
        )
        .route(
            "/api/v1/worker-launches/{launch_id}/archive",
            post(handlers::worker_launches::archive_launch),
        )
        .route(
            "/api/v1/worker-launches/{launch_id}/unarchive",
            post(handlers::worker_launches::unarchive_launch),
        )
        .route(
            "/api/v1/worker-launches/{launch_id}/stop",
            post(handlers::worker_launches::stop_launch),
        )
        .route(
            "/api/v1/worker-launches/{launch_id}/logs",
            get(handlers::worker_launches::launch_logs),
        )
        .route(
            "/api/v1/worker-tokens",
            get(handlers::worker_profiles::list_tokens)
                .post(handlers::worker_profiles::create_token),
        )
        .route(
            "/api/v1/worker-tokens/{token_id}",
            delete(handlers::worker_profiles::revoke_token),
        )
        .route(
            "/api/v1/providers",
            get(handlers::catalog::list_providers).post(handlers::catalog::create_provider),
        )
        .route(
            "/api/v1/providers/{provider_id}",
            get(handlers::catalog::get_provider)
                .patch(handlers::catalog::update_provider)
                .delete(handlers::catalog::delete_provider),
        )
        .route(
            "/api/v1/providers/{provider_id}/usage",
            get(handlers::catalog::provider_usage),
        )
        .route(
            "/api/v1/providers/probe",
            post(handlers::catalog::probe_unsaved),
        )
        .route(
            "/api/v1/providers/{provider_id}/test",
            post(handlers::catalog::probe_provider),
        )
        .route(
            "/api/v1/connectors",
            get(handlers::catalog::list_connectors),
        )
        .route(
            "/api/v1/connections",
            get(handlers::catalog::list_connections).post(handlers::catalog::create_connection),
        )
        .route(
            "/api/v1/connections/usage",
            get(handlers::catalog::connection_usage),
        )
        .route(
            "/api/v1/connections/{connection_id}",
            patch(handlers::catalog::update_connection)
                .delete(handlers::catalog::delete_connection),
        )
        .route(
            "/api/v1/connections/{connection_id}/test",
            post(handlers::catalog::test_connection),
        )
        .route(
            "/api/v1/triggers",
            get(handlers::triggers::list_triggers).post(handlers::triggers::create_trigger),
        )
        .route(
            "/api/v1/triggers/{trigger_id}",
            patch(handlers::triggers::update_trigger).delete(handlers::triggers::delete_trigger),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/observe-deployment",
            post(handlers::incidents::observe_deployment),
        )
        .route(
            "/api/v1/incidents/deployments",
            get(handlers::incidents::deployment_assessment),
        )
        .route(
            "/api/v1/incidents/deployments/{source}",
            get(handlers::incidents::deployment_progress),
        )
        .route(
            "/api/v1/incidents",
            get(handlers::incidents::list_incidents),
        )
        .route(
            "/api/v1/incidents/{id}/report",
            get(handlers::incidents::diagnosis_receipt),
        )
        .route(
            "/api/v1/incidents/{id}/history",
            get(handlers::incidents::incident_history).post(handlers::incidents::review_incident),
        )
        .route(
            "/api/v1/work",
            get(handlers::work::list_work).post(handlers::work::ask_work),
        )
        .route("/api/v1/work/{work_id}", get(handlers::work::get_work))
        .route(
            "/api/v1/work/{work_id}/cancel",
            post(handlers::work::cancel),
        )
        .route(
            "/api/v1/work/{work_id}/reconcile",
            post(handlers::work::reconcile),
        )
        .route(
            "/api/v1/work/{work_id}/reopen",
            post(handlers::work::reopen),
        )
        .route(
            "/api/v1/responsibilities",
            get(handlers::responsibilities::list_responsibilities)
                .post(handlers::responsibilities::create_responsibility),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}",
            get(handlers::responsibilities::get_responsibility),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/versions",
            get(handlers::responsibilities::list_responsibility_versions)
                .post(handlers::responsibilities::add_responsibility_version),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/versions/{version}",
            get(handlers::responsibilities::get_responsibility_version),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/pause",
            post(handlers::responsibilities::pause_responsibility),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/resume",
            post(handlers::responsibilities::resume_responsibility),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/retire",
            post(handlers::responsibilities::retire_responsibility),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/occurrences",
            get(handlers::responsibilities::list_responsibility_occurrences),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/work",
            get(handlers::responsibilities::list_responsibility_work),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/work/{work_id}",
            get(handlers::responsibilities::get_responsibility_work),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/work/{work_id}/cancel",
            post(handlers::responsibilities::cancel_responsibility_work),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/work/{work_id}/reconcile",
            post(handlers::responsibilities::reconcile_responsibility_work),
        )
        .route(
            "/api/v1/responsibilities/{responsibility_id}/work/{work_id}/reopen",
            post(handlers::responsibilities::reopen_responsibility_work),
        )
        .route(
            "/api/v1/approvals",
            get(handlers::approvals::list_approvals),
        )
        .route(
            "/api/v1/approvals/{approval_id}/review",
            get(handlers::approvals::review),
        )
        .route(
            "/api/v1/approvals/{approval_id}/approve",
            post(handlers::approvals::approve),
        )
        .route(
            "/api/v1/approvals/{approval_id}/reject",
            post(handlers::approvals::reject),
        )
        .route(
            "/api/v1/dashboard/counters",
            get(handlers::dashboard::dashboard_counters),
        )
        .route(
            "/api/v1/dashboard/summary",
            get(handlers::dashboard::dashboard_summary),
        )
        .route(
            "/api/v1/settings/harness",
            get(handlers::settings::get_harness).put(handlers::settings::update_harness),
        )
        .route(
            "/api/v1/settings/change-review",
            get(handlers::changes::get_change_review).put(handlers::changes::update_change_review),
        )
        .route(
            "/api/v1/settings/approvals",
            get(handlers::settings::get_approvals).put(handlers::settings::update_approvals),
        )
        .route(
            "/api/v1/settings/access",
            get(handlers::settings::get_access).put(handlers::settings::update_access),
        )
        .route(
            "/api/v1/settings/work",
            get(handlers::settings::get_work).put(handlers::settings::update_work),
        )
        .route(
            "/api/v1/settings/demo",
            get(handlers::demo::get_demo).delete(handlers::demo::delete_demo),
        )
        .route("/api/v1/composer/draft", post(handlers::composer::compose))
        .route(
            "/api/v1/settings/self-learning",
            get(handlers::self_learning::get_settings)
                .put(handlers::self_learning::update_settings),
        )
        .route(
            "/api/v1/self-learning/proposals",
            get(handlers::self_learning::list_proposals),
        )
        .route(
            "/api/v1/self-learning/proposals/{proposal_id}",
            get(handlers::self_learning::get_proposal),
        )
        .route(
            "/api/v1/self-learning/proposals/{proposal_id}/approve",
            post(handlers::self_learning::approve_proposal),
        )
        .route(
            "/api/v1/self-learning/proposals/{proposal_id}/apply",
            post(handlers::self_learning::apply_proposal),
        )
        .route(
            "/api/v1/self-learning/proposals/{proposal_id}/reject",
            post(handlers::self_learning::reject_proposal),
        )
        .route(
            "/api/v1/self-learning/analyze/{execution_id}",
            post(handlers::self_learning::analyze_execution),
        )
        .route(
            "/api/v1/settings/auto-mode",
            get(handlers::auto_mode::get_auto_mode).put(handlers::auto_mode::update_auto_mode),
        )
        .route(
            "/api/v1/settings/auto-mode/status",
            get(handlers::auto_mode::get_auto_mode_status),
        )
        .route(
            "/api/v1/settings/auto-mode/test",
            post(handlers::auto_mode::test_auto_mode),
        )
        .route(
            "/api/v1/settings/oidc",
            get(handlers::settings::get_oidc).put(handlers::settings::update_oidc),
        )
        .route("/api/v1/license", get(handlers::license::overview))
        .route(
            "/api/v1/import/opencode",
            post(handlers::import::import_markdown),
        )
        .route(
            "/api/v1/import",
            post(handlers::import_portable::import_portable),
        )
        .route(
            "/api/v1/export/{resource}/{resource_id}",
            get(handlers::export::export_resource),
        )
        .route(
            "/api/v1/sharing/{resource}/bulk",
            axum::routing::patch(handlers::sharing::bulk_share),
        )
        .route(
            "/api/v1/sharing/{resource}/{resource_id}",
            get(handlers::sharing::get).patch(handlers::sharing::share),
        )
        .route(
            "/api/v1/teams",
            get(handlers::access_teams::list).post(handlers::access_teams::create),
        )
        .route(
            "/api/v1/team-memberships",
            get(handlers::access_teams::memberships),
        )
        .route(
            "/api/v1/teams/{team_id}",
            patch(handlers::access_teams::update).delete(handlers::access_teams::delete),
        )
        .route(
            "/api/v1/teams/{team_id}/resources",
            get(handlers::access_teams::resources),
        )
        .route(
            "/api/v1/teams/{team_id}/members",
            get(handlers::access_teams::list_members).post(handlers::access_teams::add_member),
        )
        .route(
            "/api/v1/teams/{team_id}/members/{user_id}",
            delete(handlers::access_teams::remove_member),
        )
        .route(
            "/api/v1/outputs",
            get(handlers::outputs::list).post(handlers::outputs::create),
        )
        .route(
            "/api/v1/outputs/{output_id}",
            patch(handlers::outputs::update).delete(handlers::outputs::delete),
        )
        .route(
            "/api/v1/outputs/{output_id}/test",
            post(handlers::outputs::test_output),
        )
        .route(
            "/api/v1/outputs/{output_id}/deliveries",
            get(handlers::outputs::deliveries),
        )
        .route(
            "/api/v1/env-mappings",
            get(handlers::env_mappings::list).post(handlers::env_mappings::create),
        )
        .route(
            "/api/v1/env-mappings/{mapping_id}",
            patch(handlers::env_mappings::update).delete(handlers::env_mappings::delete),
        )
        .route(
            "/api/v1/worker-profiles/{profile_id}/env-mappings",
            get(handlers::env_mappings::profile_mappings),
        )
        .route(
            "/api/v1/roles",
            get(handlers::roles::list).post(handlers::roles::create),
        )
        .route(
            "/api/v1/roles/{role_id}",
            patch(handlers::roles::update).delete(handlers::roles::delete),
        )
        .route(
            "/api/v1/tool-policies",
            get(handlers::tool_policies::list).post(handlers::tool_policies::create),
        )
        .route(
            "/api/v1/tool-policies/{policy_id}",
            patch(handlers::tool_policies::update).delete(handlers::tool_policies::delete),
        )
        .route(
            "/a2a/agents/{agent_id}/.well-known/agent-card.json",
            get(handlers::a2a::agent_card),
        )
        .route(
            "/a2a/agents/{agent_id}/.well-known/agent.json",
            get(handlers::a2a::agent_card_legacy),
        )
        .route(
            "/a2a/agents/{agent_id}/invoke/.well-known/agent-card.json",
            get(handlers::a2a::agent_card_invoke),
        )
        .route(
            "/a2a/agents/{agent_id}/invoke/.well-known/agent.json",
            get(handlers::a2a::agent_card_invoke_legacy),
        )
        .route("/a2a/agents/{agent_id}", post(handlers::a2a::agent_rpc))
        .route(
            "/a2a/agents/{agent_id}/invoke",
            post(handlers::a2a::agent_rpc_invoke),
        )
        .route(
            "/a2a/teams/{team_id}/.well-known/agent-card.json",
            get(handlers::a2a::team_card),
        )
        .route(
            "/a2a/teams/{team_id}/.well-known/agent.json",
            get(handlers::a2a::team_card_legacy),
        )
        .route(
            "/a2a/teams/{team_id}/invoke/.well-known/agent-card.json",
            get(handlers::a2a::team_card_invoke),
        )
        .route(
            "/a2a/teams/{team_id}/invoke/.well-known/agent.json",
            get(handlers::a2a::team_card_invoke_legacy),
        )
        .route("/a2a/teams/{team_id}", post(handlers::a2a::team_rpc))
        .route(
            "/a2a/teams/{team_id}/invoke",
            post(handlers::a2a::team_rpc_invoke),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::auth::require_auth,
        ));

    let worker = Router::new()
        .route("/api/v1/worker/session", get(handlers::worker_api::session))
        .route(
            "/api/v1/worker/heartbeat",
            post(handlers::worker_api::heartbeat),
        )
        .route(
            "/api/v1/worker/heartbeat/{worker_id}",
            delete(handlers::worker_api::offline),
        )
        .route("/api/v1/worker/claim", post(handlers::worker_api::claim))
        .route(
            "/api/v1/worker/executions/{execution_id}/context",
            get(handlers::worker_api::context),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/running",
            post(handlers::worker_api::running),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/github-writes",
            post(handlers::worker_api::github_write),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/bound-writes",
            post(handlers::worker_api::bound_write),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/checks",
            post(handlers::worker_api::check_receipt),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/bound-checks",
            post(handlers::worker_api::bound_check_receipt),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/step-outcome",
            post(handlers::worker_api::step_outcome),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/artifacts",
            post(handlers::worker_api::store_artifact),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/artifacts/{artifact_id}",
            get(handlers::worker_api::read_artifact),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/review-evidence",
            post(handlers::worker_api::review_evidence),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/events",
            post(handlers::worker_api::event),
        )
        .route(
            "/api/v1/worker/executions/{execution_id}/complete",
            post(handlers::worker_api::complete),
        )
        .route(
            "/api/v1/worker/memory/list",
            post(handlers::worker_api::list_memory),
        )
        .route(
            "/api/v1/worker/memory/store",
            post(handlers::worker_api::store_memory),
        )
        .route("/api/v1/worker/env", get(handlers::worker_api::resolve_env))
        .route(
            "/api/v1/worker/executions/{execution_id}/cancel",
            get(handlers::worker_api::cancel_requested),
        )
        .route(
            "/api/v1/worker/approvals",
            post(handlers::worker_api::create_approval),
        )
        .route(
            "/api/v1/worker/approvals/{approval_id}/consume",
            post(handlers::worker_api::consume_approval),
        )
        .route(
            "/api/v1/worker/approvals/{approval_id}/wait",
            get(handlers::worker_api::await_approval),
        )
        .route("/api/v1/worker/audit", post(handlers::worker_api::audit))
        .route(
            "/api/v1/worker/executions/{execution_id}/decision",
            post(handlers::worker_api::decision),
        )
        .route(
            "/api/v1/worker/runtimes/{runtime_id}/instance/lease",
            post(handlers::worker_api::acquire_instance),
        )
        .route(
            "/api/v1/worker/runtimes/{runtime_id}/instance/renew",
            post(handlers::worker_api::renew_instance),
        )
        .route(
            "/api/v1/worker/runtimes/{runtime_id}/instance/release",
            post(handlers::worker_api::release_instance),
        )
        .route(
            "/api/v1/worker/connections/{connection_id}",
            get(handlers::worker_api::connection),
        )
        .route(
            "/api/v1/worker/intake/sources/{source_id}/deployment",
            post(handlers::worker_intake::deployment),
        )
        .route(
            "/api/v1/worker/intake/sources/{source_id}/investigate",
            post(handlers::worker_intake::claim_diagnosis),
        )
        .route(
            "/api/v1/worker/intake/sources/{source_id}/deliver",
            post(handlers::worker_intake::deliver_diagnosis),
        )
        .route(
            "/api/v1/worker/intake/sources/{source_id}/lease",
            post(handlers::worker_intake::acquire),
        )
        .route(
            "/api/v1/worker/intake/sources/{source_id}/renew",
            post(handlers::worker_intake::renew),
        )
        .route(
            "/api/v1/worker/intake/sources/{source_id}/release",
            post(handlers::worker_intake::release),
        )
        .route(
            "/api/v1/worker/intake/sources/{source_id}/checkpoint",
            get(handlers::worker_intake::checkpoint),
        )
        .route(
            "/api/v1/worker/intake/batches",
            post(handlers::worker_intake::admit).layer(DefaultBodyLimit::max(
                crate::error::body_limit(&state, crate::error::INTAKE_BATCHES_PATH),
            )),
        );

    let mut public = Router::new()
        .route("/healthz", get(handlers::health::healthz))
        .route("/readyz", get(handlers::health::readyz))
        .route("/api/v1/meta", get(handlers::health::meta))
        .route("/api/v1/auth/oidc/config", get(handlers::auth_oidc::config))
        .route("/api/v1/auth/oidc/token", post(handlers::auth_oidc::token))
        .merge(SwaggerUi::new("/docs").url("/api/v1/openapi.json", ApiDoc::openapi()))
        // Anonymous surface only: protected and worker-protocol routes keep their
        // existing auth behaviour (including dev anonymous mode).
        .layer(middleware::from_fn_with_state(
            state.rate_limiter.clone(),
            crate::rate_limit::enforce,
        ));
    // With a dedicated metrics listener the public port does not expose `/metrics`.
    if !state.metrics_access.dedicated_listener {
        public = public.route(
            "/metrics",
            get(handlers::health::metrics).layer(middleware::from_fn_with_state(
                state.rate_limiter.clone(),
                crate::rate_limit::enforce,
            )),
        );
    }

    Router::new()
        .merge(public)
        .merge(worker)
        .merge(protected)
        .fallback(crate::error::not_found_fallback)
        .layer(middleware::from_fn(crate::extract::reject_nul_in_uri))
        // Limit checks run inside `instrument` and `envelope_rejections`: a 413/414 is
        // then an ordinary ORBIT error with a request id (#443).
        .layer(DefaultBodyLimit::max(state.max_body_bytes))
        .layer(middleware::from_fn(crate::error::limit_uri_length))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::error::limit_body_length,
        ))
        // Inside `instrument` so the request id is available to the envelope.
        .layer(middleware::from_fn(crate::error::envelope_rejections))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::request_id::instrument,
        ))
        .layer(TraceLayer::new_for_http())
        .layer(cors)
        .with_state(state)
}

/// Router for the dedicated metrics listener (`ORBIT_METRICS_ADDR`): `/metrics` and a
/// liveness probe, nothing else. It carries no rate limiter (scrapes come from one
/// address at a fixed interval) and no CORS, and its requests are not counted in the
/// HTTP metrics.
pub fn build_metrics_router(state: AppState) -> Router {
    Router::new()
        .route("/metrics", get(handlers::health::metrics))
        .route("/healthz", get(handlers::health::healthz))
        .with_state(state)
}

fn build_cors(state: &AppState) -> CorsLayer {
    let origins = &state.cors_origins;
    if origins.iter().any(|origin| origin == "*") {
        return CorsLayer::new()
            .allow_origin(Any)
            .allow_methods([
                Method::GET,
                Method::POST,
                Method::PATCH,
                Method::PUT,
                Method::DELETE,
                Method::OPTIONS,
            ])
            .allow_headers(Any);
    }
    let parsed: Vec<HeaderValue> = origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(parsed))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            header::IF_MATCH,
            header::HeaderName::from_static("idempotency-key"),
            header::HeaderName::from_static("last-event-id"),
            header::HeaderName::from_static("x-request-id"),
        ])
        .expose_headers([header::HeaderName::from_static("x-request-id")])
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use utoipa::OpenApi;

    use crate::openapi::ApiDoc;

    /// The worker protocol is an internal contract between `orbit-api` and
    /// `orbit-worker`; it is versioned with the binaries, not published.
    const INTERNAL_PREFIX: &str = "/api/v1/worker/";

    /// `(METHOD, path)` for every `.route(...)` call in this file.
    fn routed_operations() -> BTreeSet<(String, String)> {
        let source = include_str!("routes.rs");
        // Only the router definition; this test module would otherwise match itself.
        let source = &source[..source.find("#[cfg(test)]").expect("test module marker")];
        let mut operations = BTreeSet::new();
        let mut rest = source;
        while let Some(start) = rest.find(".route(") {
            rest = &rest[start + ".route(".len()..];
            let open = rest.find('"').expect("route path");
            let close = open + 1 + rest[open + 1..].find('"').expect("route path end");
            let path = rest[open + 1..close].to_string();
            // The handler expression runs to the parenthesis that closes `.route(`.
            let mut depth = 1usize;
            let mut end = close + 1;
            for (offset, character) in rest[close + 1..].char_indices() {
                match character {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = close + 1 + offset;
                    break;
                }
            }
            let handlers = &rest[close + 1..end];
            for method in ["get", "post", "patch", "put", "delete"] {
                let call = format!("{method}(");
                let used = handlers.match_indices(&call).any(|(index, _)| {
                    // `get(` must be a routing call, not the tail of another identifier.
                    !handlers[..index]
                        .chars()
                        .next_back()
                        .is_some_and(|previous| previous.is_alphanumeric() || previous == '_')
                });
                if used {
                    operations.insert((method.to_uppercase(), path.clone()));
                }
            }
            rest = &rest[end..];
        }
        operations
    }

    fn documented_operations() -> BTreeSet<(String, String)> {
        let spec = serde_json::to_value(ApiDoc::openapi()).expect("serializable spec");
        let mut operations = BTreeSet::new();
        for (path, item) in spec["paths"].as_object().expect("paths") {
            for method in item.as_object().expect("path item").keys() {
                if ["get", "post", "patch", "put", "delete"].contains(&method.as_str()) {
                    operations.insert((method.to_uppercase(), path.clone()));
                }
            }
        }
        operations
    }

    /// AGENTS.md: API change → regenerated OpenAPI client. That only works when the
    /// spec describes exactly what the router serves, so drift fails the build here.
    #[test]
    fn openapi_document_matches_the_router() {
        let routed: BTreeSet<_> = routed_operations()
            .into_iter()
            .filter(|(_, path)| !path.starts_with(INTERNAL_PREFIX))
            .collect();
        let documented = documented_operations();
        assert!(routed.len() > 100, "route parser found too little");

        let undocumented: Vec<_> = routed.difference(&documented).collect();
        let unrouted: Vec<_> = documented.difference(&routed).collect();
        assert!(
            undocumented.is_empty() && unrouted.is_empty(),
            "routes missing from ApiDoc (add the handler to `paths(...)` in openapi.rs): \
             {undocumented:#?}\noperations in ApiDoc with no route (route it or drop it): \
             {unrouted:#?}"
        );
    }

    /// The committed document is what `packages/api-client` is generated from (the web
    /// job checks that half). The version is ignored so a release bump alone is not drift.
    #[test]
    fn committed_openapi_document_is_current() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/api-client/openapi.json"
        );
        let committed = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("{path}: {error}. Run `pnpm api:generate`."));
        let mut committed: serde_json::Value =
            serde_json::from_str(&committed).expect("openapi.json is valid JSON");
        let mut current = serde_json::to_value(ApiDoc::openapi()).expect("serializable spec");
        for spec in [&mut committed, &mut current] {
            spec["info"]["version"] = serde_json::Value::Null;
        }
        assert!(
            committed == current,
            "packages/api-client/openapi.json is stale: the API changed. \
             Run `pnpm api:generate` and commit openapi.json and src/schema.d.ts."
        );
    }

    #[test]
    fn provider_kind_schema_uses_the_wire_names() {
        let spec = serde_json::to_value(ApiDoc::openapi()).expect("serializable spec");
        let values = &spec["components"]["schemas"]["ProviderKind"]["enum"];
        assert_eq!(
            values,
            &serde_json::json!(["openai_compatible", "anthropic", "harness_managed"])
        );
        for kind in ["openai_compatible", "anthropic", "harness_managed"] {
            let parsed = orbit_contracts::ProviderKind::parse(kind).expect("known kind");
            assert_eq!(serde_json::json!(parsed), serde_json::json!(kind));
        }
    }
}
