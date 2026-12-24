//! HTTP client for the worker-facing control-plane API.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use orbit_contracts::{DecisionOutcome, ModelEndpoint, ModelSelection, ResolvedModel, SecretLease};
use orbit_domain::{AgentSpec, GrantedCapability};
use orbit_store::{Approval, Connection, ConnectorRecord, ExecutionRecord, Skill};

use crate::retry::RetryPolicy;

/// The longest one read waits for an approval; the API holds a request no longer.
pub const APPROVAL_POLL_SECONDS: u64 = 900;

#[derive(Clone)]
pub struct WorkerClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSession {
    pub profile_name: Option<String>,
    pub harnesses: Vec<String>,
    pub target: Option<String>,
    pub execution_driver: Option<String>,
    pub agent_ids: Vec<Uuid>,
    #[serde(default)]
    pub allow_web_search: bool,
    #[serde(default)]
    pub allow_web_fetch: bool,
    #[serde(default)]
    pub native_tool_permissions: serde_json::Value,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSecret {
    pub secret_ref: String,
    pub value: String,
}

/// `Debug` never prints the plaintext value (AGENTS.md rule 4, #451): a future
/// `tracing::debug!(?context)` or error dump must not leak a credential.
impl std::fmt::Debug for WorkerSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerSecret")
            .field("secret_ref", &self.secret_ref)
            .field("value", &"[redacted]")
            .finish()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerModel {
    pub selection: ModelSelection,
    #[serde(default)]
    pub endpoint: Option<ModelEndpoint>,
    #[serde(default)]
    pub credential: Option<WorkerSecret>,
}

impl WorkerModel {
    pub fn into_resolved(self) -> ResolvedModel {
        ResolvedModel {
            selection: self.selection,
            endpoint: self.endpoint,
            credential: self
                .credential
                .map(|secret| SecretLease::new(secret.secret_ref, secret.value)),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerExecutionContext {
    #[serde(default)]
    pub check_plan: Option<orbit_contracts::checks::CheckPlan>,
    /// The plan of a run held to a version 2 delivery binding (ADR 0020, #696).
    #[serde(default)]
    pub bound_check_plan: Option<orbit_contracts::checks::BoundCheckPlan>,
    /// The attempt of a run held to a version 2 delivery binding (#697).
    #[serde(default)]
    pub delivery_attempt: Option<orbit_contracts::binding::AttemptRef>,
    pub execution: ExecutionRecord,
    pub spec: AgentSpec,
    pub model: Option<WorkerModel>,
    pub grants: Vec<GrantedCapability>,
    pub skills: Vec<Skill>,
    #[serde(default)]
    pub tool_policies: Vec<orbit_domain::ToolPolicyRule>,
    #[serde(default)]
    pub env: Vec<WorkerEnv>,
    #[serde(default)]
    pub subagent_models: Vec<WorkerSubagentModel>,
    /// Set for an attempt held to a completion policy (#703).
    #[serde(default)]
    pub broker_only: Option<orbit_contracts::BrokerOnly>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerSubagentModel {
    pub agent_id: Uuid,
    pub model: Option<WorkerModel>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerEnv {
    pub env_var: String,
    pub value: String,
}

/// `Debug` never prints the plaintext value (AGENTS.md rule 4, #451): a future
/// `tracing::debug!(?context)` or error dump must not leak a credential.
impl std::fmt::Debug for WorkerEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerEnv")
            .field("env_var", &self.env_var)
            .field("value", &"[redacted]")
            .finish()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaimResponse {
    execution: Option<WorkerExecutionContext>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerConnection {
    pub connection: Connection,
    pub connector: ConnectorRecord,
    pub credential: Option<WorkerSecret>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatRequest<'a> {
    pub worker_id: &'a str,
    pub harnesses: &'a [String],
    pub target: &'a str,
    pub hostname: Option<&'a str>,
    pub version: Option<&'a str>,
    pub connectors: &'a [&'a str],
    /// Command-line tools found on PATH at startup (ADR 0018).
    pub tools: &'a [orbit_contracts::WorkerToolReport],
    pub boot_id: Uuid,
    #[serde(rename = "startedAt")]
    pub boot_started_at: chrono::DateTime<chrono::Utc>,
    pub active_execution_ids: &'a [Uuid],
    /// What this worker guarantees per code host (ADR 0020, #703).
    pub guarantees: &'a orbit_domain::guarantees::WorkerGuarantees,
    /// Where it found a code-host credential its harness could reach.
    pub isolation: &'a [orbit_contracts::IsolationFinding],
    /// How many runs it takes at once.
    pub concurrency: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimRequest<'a> {
    pub worker_id: &'a str,
    pub harnesses: &'a [String],
    pub target: &'a str,
    pub agent_ids: &'a [Uuid],
    pub version: Option<&'a str>,
    pub connectors: &'a [&'a str],
    /// Slugs of the command-line tools found at startup (ADR 0018).
    pub tools: &'a [String],
    /// What this worker guarantees per code host (ADR 0020, #703).
    pub guarantees: &'a orbit_domain::guarantees::WorkerGuarantees,
    /// As in the heartbeat, so a restart before the next one still ends this run.
    pub boot_id: Uuid,
    #[serde(rename = "startedAt")]
    pub boot_started_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionCheckRequest {
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    pub arguments: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionCheckResponse {
    pub decision: DecisionOutcome,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventRequest<'a> {
    pub kind: &'a str,
    pub level: &'a str,
    pub message: &'a str,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompleteRequest<'a> {
    pub status: &'a str,
    pub output: Option<serde_json::Value>,
    pub error: Option<serde_json::Value>,
    pub usage: Option<serde_json::Value>,
    pub session_ref: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelResponse {
    cancel_requested: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateApprovalRequest {
    execution_id: Uuid,
    action: serde_json::Value,
    wait_seconds: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditRequest<'a> {
    execution_id: Uuid,
    action: &'a str,
    connection_id: Option<Uuid>,
    metadata: serde_json::Value,
}

/// PostgreSQL text and the API envelope reject NUL. Harness output and mail bodies can
/// contain one; replace it before any worker request is serialized, so an audit or event
/// write cannot fail and lose the run's history.
fn sanitize_nul(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => {
            serde_json::Value::String(text.replace('\0', "\u{FFFD}"))
        }
        serde_json::Value::Array(values) => {
            serde_json::Value::Array(values.into_iter().map(sanitize_nul).collect())
        }
        serde_json::Value::Object(values) => serde_json::Value::Object(
            values
                .into_iter()
                .map(|(key, value)| (key, sanitize_nul(value)))
                .collect(),
        ),
        other => other,
    }
}

impl WorkerClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> anyhow::Result<Self> {
        let http = orbit_security::client_with_custom_ca(Duration::from_secs(30));
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: token.into(),
            http,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn error(response: reqwest::Response) -> anyhow::Error {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        let message = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(|message| message.as_str())
                    .map(str::to_string)
            })
            .unwrap_or(body);
        anyhow::Error::new(crate::retry::ApiStatusError {
            status: status.as_u16(),
            message,
        })
    }

    pub(crate) async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> anyhow::Result<T> {
        let response = self
            .http
            .get(self.url(path))
            .bearer_auth(&self.token)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(response.json().await?)
    }

    pub(crate) async fn post_json<B: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: &B,
    ) -> anyhow::Result<T> {
        let body = sanitize_nul(serde_json::to_value(body)?);
        let response = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(response.json().await?)
    }

    /// Like `post_json`, with the body exactly as it is: no NUL is replaced.
    pub(crate) async fn post_verbatim<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        body: Vec<u8>,
    ) -> anyhow::Result<T> {
        let response = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(response.json().await?)
    }

    pub(crate) async fn post_empty<B: Serialize>(
        &self,
        path: &str,
        body: &B,
    ) -> anyhow::Result<()> {
        let body = sanitize_nul(serde_json::to_value(body)?);
        let response = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(())
    }

    pub async fn session(&self) -> anyhow::Result<WorkerSession> {
        self.get_json("/api/v1/worker/session").await
    }

    pub async fn heartbeat(&self, request: &HeartbeatRequest<'_>) -> anyhow::Result<()> {
        self.post_empty("/api/v1/worker/heartbeat", request).await
    }

    pub async fn offline(&self, worker_id: &str) -> anyhow::Result<()> {
        let response = self
            .http
            .delete(self.url(&format!("/api/v1/worker/heartbeat/{worker_id}")))
            .bearer_auth(&self.token)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(())
    }

    pub async fn claim(
        &self,
        request: &ClaimRequest<'_>,
    ) -> anyhow::Result<Option<WorkerExecutionContext>> {
        let response: ClaimResponse = self.post_json("/api/v1/worker/claim", request).await?;
        Ok(response.execution)
    }

    /// The context of the one execution this worker was started for. Such a worker
    /// sends no claim, so its guarantees travel here (#703).
    pub async fn context(&self, execution_id: Uuid) -> anyhow::Result<WorkerExecutionContext> {
        let response = self
            .http
            .get(self.url(&format!("/api/v1/worker/executions/{execution_id}/context")))
            .bearer_auth(&self.token)
            .header(
                orbit_contracts::WORKER_GUARANTEES_HEADER,
                &crate::isolation::remembered().header,
            )
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(response.json().await?)
    }

    pub async fn running(
        &self,
        execution_id: Uuid,
        session_ref: Option<&str>,
    ) -> anyhow::Result<()> {
        self.post_empty(
            &format!("/api/v1/worker/executions/{execution_id}/running"),
            &serde_json::json!({ "sessionRef": session_ref }),
        )
        .await
    }

    /// Post one event, and again after a passing failure (`RetryPolicy::for_events`). Every
    /// attempt carries one id: a retry after a lost answer is recognised, not stored again.
    pub async fn event(
        &self,
        retry: RetryPolicy,
        execution_id: Uuid,
        request: &EventRequest<'_>,
    ) -> anyhow::Result<()> {
        let event_id = Uuid::now_v7();
        retry
            .for_events()
            .run("post event", || {
                self.event_once(execution_id, request, event_id)
            })
            .await
    }

    /// #610: the outcome a workflow step reports through the broker. A retry carries
    /// the same call id and is answered as the first call was.
    pub async fn step_outcome(
        &self,
        execution_id: Uuid,
        report: &orbit_contracts::step_result::StepOutcomeReport,
    ) -> anyhow::Result<orbit_contracts::step_result::StepOutcomeRecorded> {
        self.post_json(
            &format!("/api/v1/worker/executions/{execution_id}/step-outcome"),
            report,
        )
        .await
    }

    /// #740: store one of a step's declared artifacts. The same name and content
    /// again is answered as the first call was, so a lost answer is safe to resend.
    pub async fn store_artifact(
        &self,
        execution_id: Uuid,
        artifact: &orbit_contracts::artifact::StoreArtifact,
    ) -> anyhow::Result<orbit_contracts::artifact::ArtifactStored> {
        self.post_json(
            &format!("/api/v1/worker/executions/{execution_id}/artifacts"),
            artifact,
        )
        .await
    }

    /// #740: read an artifact a step before this one handed over. The API decides
    /// again whether this execution may read it.
    pub async fn read_artifact(
        &self,
        execution_id: Uuid,
        artifact_id: Uuid,
    ) -> anyhow::Result<orbit_contracts::artifact::ArtifactRead> {
        self.get_json(&format!(
            "/api/v1/worker/executions/{execution_id}/artifacts/{artifact_id}"
        ))
        .await
    }

    /// Post an event with an id the API uses to recognise a retry of the same post, so an
    /// event whose response was lost is not stored twice (#433). Pass the same `event_id`
    /// to every attempt of one event.
    async fn event_once(
        &self,
        execution_id: Uuid,
        request: &EventRequest<'_>,
        event_id: Uuid,
    ) -> anyhow::Result<()> {
        let mut body = serde_json::to_value(request)?;
        if let Some(object) = body.as_object_mut() {
            object.insert("eventId".into(), serde_json::json!(event_id));
        }
        let _: serde_json::Value = self
            .post_json(
                &format!("/api/v1/worker/executions/{execution_id}/events"),
                &body,
            )
            .await?;
        Ok(())
    }

    pub async fn complete(
        &self,
        execution_id: Uuid,
        request: &CompleteRequest<'_>,
    ) -> anyhow::Result<bool> {
        let response: serde_json::Value = self
            .post_json(
                &format!("/api/v1/worker/executions/{execution_id}/complete"),
                request,
            )
            .await?;
        Ok(response
            .get("updated")
            .and_then(|value| value.as_bool())
            .unwrap_or(false))
    }

    pub async fn cancel_requested(&self, execution_id: Uuid) -> anyhow::Result<bool> {
        let response: CancelResponse = self
            .get_json(&format!("/api/v1/worker/executions/{execution_id}/cancel"))
            .await?;
        Ok(response.cancel_requested)
    }

    pub async fn connection(
        &self,
        execution_id: Uuid,
        connection_id: Uuid,
    ) -> anyhow::Result<WorkerConnection> {
        self.get_json(&format!(
            "/api/v1/worker/connections/{connection_id}?executionId={execution_id}"
        ))
        .await
    }

    pub async fn check_receipt(
        &self,
        id: Uuid,
        report: &orbit_contracts::checks::CheckReport,
    ) -> anyhow::Result<()> {
        self.post_empty(&format!("/api/v1/worker/executions/{id}/checks"), report)
            .await
    }

    /// A version 2 check receipt, with the digest of the attempt it was produced for.
    pub async fn bound_check_receipt(
        &self,
        id: Uuid,
        receipt: &orbit_contracts::checks::BoundCheckReport,
    ) -> anyhow::Result<()> {
        self.post_empty(
            &format!("/api/v1/worker/executions/{id}/bound-checks"),
            receipt,
        )
        .await
    }

    /// The diff a reviewer is shown for a proposal (#659). Best effort: without it the
    /// approval still works and the reviewer is told to use a checkout.
    pub async fn review_evidence(
        &self,
        id: Uuid,
        upload: &orbit_contracts::review::AnyReviewUpload,
    ) -> anyhow::Result<()> {
        self.post_empty(
            &format!("/api/v1/worker/executions/{id}/review-evidence"),
            upload,
        )
        .await
    }

    /// Layer 5 decision check for a tool call in the deterministic default-ask band.
    pub async fn decision(
        &self,
        execution_id: Uuid,
        request: &DecisionCheckRequest,
    ) -> anyhow::Result<DecisionCheckResponse> {
        let response = self
            .http
            .post(self.url(&format!(
                "/api/v1/worker/executions/{execution_id}/decision"
            )))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(135))
            .json(&sanitize_nul(serde_json::to_value(request)?))
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(response.json().await?)
    }

    pub async fn create_approval(
        &self,
        execution_id: Uuid,
        action: serde_json::Value,
        wait_seconds: u64,
    ) -> anyhow::Result<Approval> {
        self.post_json(
            "/api/v1/worker/approvals",
            &CreateApprovalRequest {
                execution_id,
                action,
                wait_seconds,
            },
        )
        .await
    }

    pub async fn consume_approval(
        &self,
        execution_id: Uuid,
        approval_id: Uuid,
        digest: String,
    ) -> anyhow::Result<()> {
        self.post_empty(
            &format!("/api/v1/worker/approvals/{approval_id}/consume"),
            &orbit_contracts::proposal::ConsumeProposal {
                execution_id,
                digest,
            },
        )
        .await
    }

    /// Record one half of a GitHub write receipt. An error means: do not write.
    pub async fn github_write(
        &self,
        execution_id: Uuid,
        receipt: &orbit_contracts::delivery::GithubWriteReceipt,
    ) -> anyhow::Result<()> {
        self.post_empty(
            &format!("/api/v1/worker/executions/{execution_id}/github-writes"),
            receipt,
        )
        .await
    }

    /// Record one half of a version 2 write receipt (#698). An error means: do not
    /// write.
    pub async fn bound_write(
        &self,
        execution_id: Uuid,
        receipt: &orbit_contracts::delivery::BoundWriteReceipt,
    ) -> anyhow::Result<()> {
        self.post_empty(
            &format!("/api/v1/worker/executions/{execution_id}/bound-writes"),
            receipt,
        )
        .await
    }

    pub async fn await_approval(
        &self,
        execution_id: Uuid,
        approval_id: Uuid,
        seconds: u64,
    ) -> anyhow::Result<Approval> {
        // Approval waits are deliberately long; the default client timeout is for
        // ordinary control-plane calls and would abort while a human is deciding.
        let response = self
            .http
            .get(self.url(&format!(
                "/api/v1/worker/approvals/{approval_id}/wait?executionId={execution_id}&seconds={seconds}"
            )))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(seconds.clamp(1, APPROVAL_POLL_SECONDS) + 15))
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Self::error(response).await);
        }
        Ok(response.json().await?)
    }

    /// Write one audit row. A row has no id that would show a repeat, so it is sent again
    /// only when it cannot have arrived.
    pub async fn audit(
        &self,
        execution_id: Uuid,
        action: &str,
        connection_id: Option<Uuid>,
        metadata: serde_json::Value,
    ) -> anyhow::Result<()> {
        let request = AuditRequest {
            execution_id,
            action,
            connection_id,
            metadata,
        };
        let never_sent = |error: &anyhow::Error| {
            error
                .downcast_ref::<reqwest::Error>()
                .is_some_and(orbit_security::never_sent)
        };
        RetryPolicy::lifecycle()
            .for_events()
            .run_if("write audit row", never_sent, || {
                self.post_empty("/api/v1/worker/audit", &request)
            })
            .await
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn token(&self) -> &str {
        &self.token
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct WorkerMemoryEntry {
    #[serde(default)]
    pub id: Option<uuid::Uuid>,
    pub kind: String,
    pub content: String,
}

impl WorkerClient {
    pub async fn list_memory(
        &self,
        execution_id: uuid::Uuid,
        agent_id: uuid::Uuid,
        query: Option<&str>,
    ) -> anyhow::Result<Vec<WorkerMemoryEntry>> {
        self.post_json(
            "/api/v1/worker/memory/list",
            &serde_json::json!({
                "executionId": execution_id,
                "agentId": agent_id,
                "query": query,
            }),
        )
        .await
    }

    pub async fn store_memory(
        &self,
        execution_id: uuid::Uuid,
        agent_id: uuid::Uuid,
        kind: &str,
        content: &str,
        metadata: &serde_json::Value,
    ) -> anyhow::Result<()> {
        self.post_empty(
            "/api/v1/worker/memory/store",
            &serde_json::json!({
                "executionId": execution_id,
                "agentId": agent_id,
                "kind": kind,
                "content": content,
                "metadata": metadata,
            }),
        )
        .await
    }
}

impl WorkerClient {
    /// Fetch the worker profile's resolved environment variables. Transport failures,
    /// non-2xx answers and malformed bodies are errors: an empty list means "no mappings",
    /// never "the lookup failed".
    pub async fn resolve_env(&self) -> anyhow::Result<Vec<(String, String)>> {
        let entries: Vec<WorkerEnv> = self.get_json("/api/v1/worker/env").await?;
        Ok(entries
            .into_iter()
            .map(|entry| (entry.env_var, entry.value))
            .collect())
    }
}

#[cfg(test)]
mod redaction_tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_secret_values() {
        let secret = WorkerSecret {
            secret_ref: "secret://provider/1".into(),
            value: "sk-plaintext".into(),
        };
        let env = WorkerEnv {
            env_var: "GH_TOKEN".into(),
            value: "ghp-plaintext".into(),
        };
        for text in [format!("{secret:?}"), format!("{env:?}")] {
            assert!(!text.contains("plaintext"), "{text}");
            assert!(text.contains("[redacted]"), "{text}");
        }
    }
}

#[cfg(test)]
mod sanitize_tests {
    use super::sanitize_nul;

    /// Memory content comes from the harness's summary and the task, which can hold a
    /// NUL. The API refuses one; the memory calls replace it like every other request.
    #[tokio::test]
    async fn memory_requests_replace_nul() {
        use std::sync::{Arc, Mutex};
        let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = bodies.clone();
        let app = axum::Router::new().fallback(move |body: String| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(body);
                axum::Json(serde_json::json!([]))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = super::WorkerClient::new(url, "worker-token").unwrap();
        let id = uuid::Uuid::nil();
        client.list_memory(id, id, Some("a\u{0}b")).await.unwrap();
        client
            .store_memory(
                id,
                id,
                "summary",
                "c\u{0}d",
                &serde_json::json!({"e": "f\u{0}g"}),
            )
            .await
            .unwrap();
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        for body in bodies.iter() {
            assert!(!body.contains("\\u0000"), "{body}");
            assert!(body.contains('\u{FFFD}'), "{body}");
        }
    }

    #[test]
    fn nul_is_replaced_recursively() {
        let value = serde_json::json!({
            "message": "a\u{0}b",
            "items": ["c\u{0}d", {"nested": "e\u{0}f"}]
        });
        assert_eq!(
            sanitize_nul(value).to_string(),
            serde_json::json!({
                "message": "a\u{FFFD}b",
                "items": ["c\u{FFFD}d", {"nested": "e\u{FFFD}f"}]
            })
            .to_string()
        );
    }
}

/// The control plane's instance lease for one worker identity (#88).
pub struct ClientLeases {
    pub client: WorkerClient,
    pub worker_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LeaseBody<'a, T: Serialize> {
    worker_id: &'a str,
    #[serde(flatten)]
    rest: T,
}

#[derive(Serialize)]
struct NoFields {}

/// The control plane answered that this worker has no claim on the runtime: it is gone,
/// outside the worker's scope, stopped, or held by another worker.
fn lease_denied(status: Option<u16>) -> bool {
    matches!(status, Some(403 | 404 | 409))
}

#[async_trait::async_trait]
impl crate::instances::InstanceLeases for ClientLeases {
    async fn acquire(
        &self,
        runtime_id: Uuid,
    ) -> Result<orbit_contracts::InstanceLeaseGrant, crate::instances::LeaseRefusal> {
        use crate::instances::LeaseRefusal;
        self.client
            .post_json(
                &format!("/api/v1/worker/runtimes/{runtime_id}/instance/lease"),
                &LeaseBody {
                    worker_id: &self.worker_id,
                    rest: NoFields {},
                },
            )
            .await
            .map_err(|error| {
                if lease_denied(crate::retry::status_of(&error)) {
                    LeaseRefusal::Refused(error.to_string())
                } else {
                    LeaseRefusal::Unavailable(error.to_string())
                }
            })
    }

    async fn renew(
        &self,
        runtime_id: Uuid,
        fence: i64,
        state: orbit_contracts::InstanceState,
    ) -> Result<Option<u64>, String> {
        let answer: Result<orbit_contracts::InstanceLeaseStatus, _> = self
            .client
            .post_json(
                &format!("/api/v1/worker/runtimes/{runtime_id}/instance/renew"),
                &LeaseBody {
                    worker_id: &self.worker_id,
                    rest: orbit_contracts::InstanceLeaseRenewal { fence, state },
                },
            )
            .await;
        match answer {
            Ok(status) if status.held => Ok(Some(status.lease_seconds)),
            Ok(_) => Ok(None),
            Err(error) if lease_denied(crate::retry::status_of(&error)) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn release(&self, runtime_id: Uuid, fence: i64) {
        let released = self
            .client
            .post_empty(
                &format!("/api/v1/worker/runtimes/{runtime_id}/instance/release"),
                &LeaseBody {
                    worker_id: &self.worker_id,
                    rest: orbit_contracts::InstanceLeaseRelease { fence },
                },
            )
            .await;
        if let Err(error) = released {
            tracing::warn!(%runtime_id, %error,
                "instance lease was not released; it lapses on its own");
        }
    }
}
