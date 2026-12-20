use std::time::{Duration, Instant};

use async_trait::async_trait;
use orbit_contracts::{
    ExecutionOutcome, ExecutionRequest, HarnessAdapter, HarnessCapabilities, HarnessConfig,
    HarnessDescriptor, HarnessError, HarnessErrorKind, HarnessEvent, HarnessEventKind,
    HarnessHealth, HarnessInstance, InstanceRequest, InstanceState, InstanceStatus, TurnRequest,
};
use serde_json::Value;

use orbit_domain::{
    ExecutionMode, ExecutionStatus, HarnessKind, ImplementationStatus, LogLevel, Usage,
    ValidationReport,
};

/// Deterministic, in-process harness used for development, demos and contract tests.
///
/// It never executes untrusted code; it simulates a harness so the full control-plane
/// flow (queue → dispatch → events → terminal state) can be exercised without credentials.
#[derive(Debug, Clone)]
pub struct MockHarnessAdapter {
    /// The pause before each step when the harness config sets no `stepDelayMs`.
    pub step_delay: Duration,
}

impl Default for MockHarnessAdapter {
    fn default() -> Self {
        Self {
            step_delay: Duration::from_millis(50),
        }
    }
}

impl MockHarnessAdapter {
    pub fn descriptor() -> HarnessDescriptor {
        HarnessDescriptor {
            kind: HarnessKind::Mock,
            name: "Mock harness".into(),
            description:
                "Deterministic local harness for development and testing. Does not call a model."
                    .into(),
            capabilities: HarnessCapabilities {
                supports_sessions: true,
                supports_resume: true,
                supports_streaming: true,
                supports_cancel: true,
                supports_instances: true,
                supports_tool_events: true,
                supports_usage_reporting: true,
                harness_managed_providers: false,
                supports_platform_providers: true,
                execution_modes: vec![ExecutionMode::OnDemand, ExecutionMode::LongRunning],
                max_timeout_seconds: 3600,
                max_memory_mb: 2048,
            },
            implementation_status: ImplementationStatus::Available,
            config_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "stepDelayMs": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "slowMs": { "type": "integer", "minimum": 0, "maximum": 60000 },
                    "script": {
                        "type": "string",
                        "enum": ["notes"],
                        "description": "Scripted tool use through the worker's tool broker. 'notes' reads the notes of the agent's mock connection and asks to create one."
                    }
                }
            }),
            docs_url: None,
        }
    }

    async fn emit(sender: &Option<tokio::sync::mpsc::Sender<HarnessEvent>>, event: HarnessEvent) {
        if let Some(sender) = sender {
            let _ = sender.send(event).await;
        }
    }

    /// `session` receives the session ref as soon as it is known, so a run that is
    /// cancelled or times out can still report which session it belonged to.
    async fn run(
        request: ExecutionRequest,
        session: std::sync::Arc<std::sync::OnceLock<String>>,
        step_delay: Duration,
    ) -> Result<ExecutionOutcome, HarnessError> {
        let started = Instant::now();
        let step_delay = request
            .harness_config
            .get("stepDelayMs")
            .and_then(Value::as_u64)
            .map_or(step_delay, |ms| Duration::from_millis(ms.min(10_000)));
        let task = request.input.task.trim().to_string();
        let task_is_empty = task.is_empty();
        let session_ref = request
            .session
            .session_ref
            .clone()
            .unwrap_or_else(|| format!("mock-{}", uuid::Uuid::now_v7()));
        let _ = session.set(session_ref.clone());

        Self::emit(&request.events, HarnessEvent::started(&session_ref)).await;
        Self::emit(
            &request.events,
            HarnessEvent::log(LogLevel::Info, "mock harness: received execution").with_data(
                serde_json::json!({
                    "autonomy": request.autonomy.level(),
                    "trustedSource": request.input.provenance.source,
                    "untrusted": !request.input.provenance.trusted,
                }),
            ),
        )
        .await;

        if request.session.session_ref.is_none() {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        // A workflow step with outcomes is told to end with `OUTCOME: <a | b>`. The mock
        // follows that instruction so workflows can be tried without a model: it reports
        // the first listed outcome, or the one a `[outcome:a,b]` marker in the task names
        // for this run of the step (first label for the first run, and so on).
        let (task_without_marker, outcome_marker) = split_outcome_marker(&task);
        let outcome = mock_outcome(
            &request.instructions.system,
            outcome_marker.as_deref(),
            request
                .input
                .payload
                .get("stepAttempt")
                .and_then(Value::as_u64)
                .unwrap_or(1),
        );

        if task_without_marker.contains("fail") {
            Self::emit(
                &request.events,
                HarnessEvent::new(
                    HarnessEventKind::Error,
                    LogLevel::Error,
                    "simulated harness failure",
                ),
            )
            .await;
            let mut outcome = ExecutionOutcome::failed(HarnessError::new(
                HarnessErrorKind::ExecutionFailed,
                "simulated failure requested by the task",
            ));
            outcome.session_ref = Some(session_ref);
            outcome.usage.wall_time_ms = Some(started.elapsed().as_millis() as i64);
            return Ok(outcome);
        }

        if task.contains("slow") {
            let slow_ms = request
                .harness_config
                .get("slowMs")
                .and_then(Value::as_u64)
                .unwrap_or(25_000);
            tokio::time::sleep(Duration::from_millis(slow_ms)).await;
        }

        // A scripted run calls tools through the worker's broker instead of composing a
        // canned answer. The script is chosen by the harness config, never by the task.
        let script = match crate::mock_script::requested(&request.harness_config) {
            Some(crate::mock_script::NOTES_SCRIPT) => {
                tokio::time::sleep(step_delay).await;
                match crate::mock_script::run_notes(&request).await {
                    Ok(result) => Some(result),
                    Err(error) => {
                        Self::emit(
                            &request.events,
                            HarnessEvent::new(
                                HarnessEventKind::Error,
                                LogLevel::Error,
                                error.message.clone(),
                            ),
                        )
                        .await;
                        let mut outcome = ExecutionOutcome::failed(error);
                        outcome.session_ref = Some(session_ref);
                        outcome.usage.wall_time_ms = Some(started.elapsed().as_millis() as i64);
                        return Ok(outcome);
                    }
                }
            }
            _ => None,
        };

        if script.is_none() {
            for (index, step) in [
                "Reading agent instructions",
                "Inspecting provided context",
                "Composing response",
            ]
            .iter()
            .enumerate()
            {
                tokio::time::sleep(step_delay).await;
                Self::emit(
                    &request.events,
                    HarnessEvent::log(LogLevel::Info, format!("{}. {}", index + 1, step)),
                )
                .await;
            }
        }

        let (script_summary, script_output) = match script {
            Some(result) => (Some(result.summary), Some(result.output)),
            None => (None, None),
        };
        let summary = if let Some(summary) = script_summary {
            summary
        } else if task_is_empty {
            "No task provided; the agent produced an empty observation.".to_string()
        } else {
            format!(
                "Mock harness processed {} characters of input for agent '{}'.",
                task.chars().count(),
                request.agent_name
            )
        };
        let summary = match &outcome {
            Some(outcome) => format!("{summary}\n\nOUTCOME: {outcome}"),
            None => summary,
        };
        let mut output = serde_json::json!({
            "summary": summary,
            "task": task,
            "harness": "mock",
            "model": request.model.as_ref().map(|m| serde_json::to_value(&m.selection).unwrap_or_default()),
            "grantedCapabilities": request.grants.iter().map(|g| g.capability.clone()).collect::<Vec<_>>(),
            "observedInput": {
                "source": request.input.provenance.source,
                "trusted": request.input.provenance.trusted,
            },
        });

        if let (Some(fields), Some(Value::Object(script))) = (output.as_object_mut(), script_output)
        {
            fields.extend(script);
        }

        Self::emit(&request.events, HarnessEvent::output(summary.clone())).await;

        let mut outcome = ExecutionOutcome::succeeded(output, Some(session_ref));
        outcome.usage = Usage {
            input_tokens: Some((task.chars().count() as i64 / 4).max(1)),
            output_tokens: Some((summary.chars().count() as i64 / 4).max(1)),
            cpu_millis: Some(started.elapsed().as_millis() as i64),
            wall_time_ms: Some(started.elapsed().as_millis() as i64),
        };
        Ok(outcome)
    }
}

#[async_trait]
impl HarnessAdapter for MockHarnessAdapter {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Mock
    }

    fn descriptor(&self) -> HarnessDescriptor {
        Self::descriptor()
    }

    async fn validate_config(&self, config: &HarnessConfig) -> ValidationReport {
        let mut report = ValidationReport::default();
        if config.kind != HarnessKind::Mock {
            report.push("type", "this adapter only accepts the 'mock' harness kind");
        }
        if let Some(delay) = config.settings.get("stepDelayMs").and_then(|v| v.as_u64()) {
            if delay > 10_000 {
                report.push("stepDelayMs", "must be <= 10000");
            }
        }
        match config.settings.get(crate::mock_script::SCRIPT_SETTING) {
            None | Some(Value::Null) => {}
            Some(Value::String(script)) if script == crate::mock_script::NOTES_SCRIPT => {}
            Some(_) => report.push("script", "must be 'notes'"),
        }
        report
    }

    async fn health(&self, _config: &HarnessConfig) -> Result<HarnessHealth, HarnessError> {
        Ok(HarnessHealth::healthy())
    }

    async fn execute(&self, request: ExecutionRequest) -> Result<ExecutionOutcome, HarnessError> {
        let timeout = Duration::from_secs(request.resources.timeout_seconds);
        let cancel = request.cancel.clone();
        let events = request.events.clone();
        let timeout_seconds = request.resources.timeout_seconds;
        let started = Instant::now();
        let pause = request.pause.clone();

        let session = std::sync::Arc::new(std::sync::OnceLock::new());
        let future = Self::run(request, session.clone(), self.step_delay);
        tokio::pin!(future);

        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                Self::emit(&events, HarnessEvent::log(LogLevel::Warn, "execution cancelled")).await;
                let mut outcome = ExecutionOutcome::failed(HarnessError::cancelled());
                outcome.status = ExecutionStatus::Cancelled;
                // A continuous runtime resumes from here: keep the session it started.
                outcome.session_ref = session.get().cloned();
                outcome
            }
            result = &mut future => result?,
            _ = pause.deadline(timeout) => {
                Self::emit(&events, HarnessEvent::new(HarnessEventKind::Error, LogLevel::Error, "execution timed out")).await;
                let mut outcome = ExecutionOutcome::failed(HarnessError::timeout(timeout_seconds));
                outcome.status = ExecutionStatus::TimedOut;
                outcome.session_ref = session.get().cloned();
                outcome
            }
        };

        let mut outcome = outcome;
        if outcome.usage.wall_time_ms.is_none() {
            outcome.usage.wall_time_ms = Some(started.elapsed().as_millis() as i64);
        }
        Ok(outcome)
    }

    async fn start_instance(
        &self,
        request: InstanceRequest,
    ) -> Result<Box<dyn HarnessInstance>, HarnessError> {
        let session_ref = request
            .session_ref
            .clone()
            .unwrap_or_else(|| format!("mock-{}", uuid::Uuid::now_v7()));
        if let Some(events) = &request.events {
            let _ = events.send(HarnessEvent::started(&session_ref)).await;
        }
        Ok(Box::new(MockInstance {
            adapter: self.clone(),
            started_at: chrono::Utc::now(),
            session_ref,
            shutdown: tokio_util::sync::CancellationToken::new(),
            progress: std::sync::Arc::new(std::sync::Mutex::new(MockProgress {
                state: InstanceState::Idle,
                turns_completed: 0,
            })),
            fixed: request,
        }))
    }
}

/// The mock's long-running instance. There is no process to keep alive: it holds what an
/// instance fixes at start and runs every turn through the same code as `execute`, in the
/// one session it was started with.
struct MockInstance {
    adapter: MockHarnessAdapter,
    fixed: InstanceRequest,
    started_at: chrono::DateTime<chrono::Utc>,
    session_ref: String,
    /// Cancelled by `stop`; ends a turn in progress.
    shutdown: tokio_util::sync::CancellationToken,
    progress: std::sync::Arc<std::sync::Mutex<MockProgress>>,
}

struct MockProgress {
    state: InstanceState,
    turns_completed: u64,
}

/// Returns the instance to `Idle` when its turn ends, including when the caller gives up
/// on the turn and drops it.
struct TurnGuard(std::sync::Arc<std::sync::Mutex<MockProgress>>);

impl Drop for TurnGuard {
    fn drop(&mut self) {
        let mut progress = self.0.lock().unwrap_or_else(|e| e.into_inner());
        progress.turns_completed += 1;
        if progress.state == InstanceState::Busy {
            progress.state = InstanceState::Idle;
        }
    }
}

#[async_trait]
impl HarnessInstance for MockInstance {
    fn instance_id(&self) -> uuid::Uuid {
        self.fixed.instance_id
    }

    fn agent_version_id(&self) -> uuid::Uuid {
        self.fixed.agent_version_id
    }

    async fn status(&self) -> InstanceStatus {
        let progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        InstanceStatus {
            state: progress.state,
            session_ref: Some(self.session_ref.clone()),
            message: None,
            turns_completed: progress.turns_completed,
            started_at: self.started_at,
            checked_at: chrono::Utc::now(),
        }
    }

    async fn run_turn(&self, turn: TurnRequest) -> Result<ExecutionOutcome, HarnessError> {
        turn.ensure_matches(self.fixed.agent_version_id)?;
        {
            let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
            if !progress.state.accepts_turn() {
                return Err(HarnessError::unavailable(format!(
                    "instance is {}",
                    progress.state.as_str()
                )));
            }
            progress.state = InstanceState::Busy;
        }
        let _guard = TurnGuard(self.progress.clone());

        // A turn ends on its own cancellation or when the instance is stopped.
        let cancel = turn.cancel.child_token();
        let request = ExecutionRequest {
            execution_id: turn.execution_id,
            agent_id: self.fixed.agent_id,
            agent_version_id: self.fixed.agent_version_id,
            agent_name: self.fixed.agent_name.clone(),
            instructions: self.fixed.instructions.clone(),
            input: turn.input,
            model: self.fixed.model.clone(),
            subagent_models: self.fixed.subagent_models.clone(),
            grants: self.fixed.grants.clone(),
            autonomy: self.fixed.autonomy,
            resources: orbit_domain::ResourceLimits {
                timeout_seconds: turn.timeout_seconds,
                ..self.fixed.resources.clone()
            },
            harness_config: self.fixed.harness_config.clone(),
            extra_env: self.fixed.extra_env.clone(),
            session: orbit_contracts::SessionRequest {
                session_ref: Some(self.session_ref.clone()),
                mode: ExecutionMode::LongRunning,
            },
            workspace: self.fixed.workspace.clone(),
            events: turn.events,
            cancel: cancel.clone(),
            pause: turn.pause,
        };
        let run = self.adapter.execute(request);
        tokio::pin!(run);
        tokio::select! {
            outcome = &mut run => outcome,
            _ = self.shutdown.cancelled() => {
                cancel.cancel();
                run.await
            }
        }
    }

    async fn stop(&self, _grace: Duration) -> InstanceStatus {
        self.shutdown.cancel();
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state = InstanceState::Stopped;
        self.status().await
    }
}

/// Split a `[outcome:a,b]` marker off a task. Returns the task without it and the labels.
fn split_outcome_marker(task: &str) -> (String, Option<String>) {
    let Some(start) = task.find("[outcome:") else {
        return (task.to_string(), None);
    };
    let Some(len) = task[start..].find(']') else {
        return (task.to_string(), None);
    };
    let labels = task[start + "[outcome:".len()..start + len].to_string();
    let rest = format!("{}{}", &task[..start], &task[start + len + 1..]);
    (rest, Some(labels))
}

/// The outcome the mock reports: `None` unless the instructions ask for one.
fn mock_outcome(system: &str, marker: Option<&str>, attempt: u64) -> Option<String> {
    let line = system
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("OUTCOME: <"))?;
    let options: Vec<&str> = line
        .trim_end_matches('>')
        .split('|')
        .map(str::trim)
        .filter(|option| !option.is_empty())
        .collect();
    let wanted: Vec<&str> = marker
        .map(|labels| labels.split(',').map(str::trim).collect())
        .unwrap_or_default();
    let index = (attempt.max(1) as usize - 1).min(wanted.len().saturating_sub(1));
    wanted
        .get(index)
        .copied()
        .filter(|label| options.contains(label))
        .or_else(|| options.first().copied())
        .map(str::to_string)
}

#[cfg(test)]
mod outcome_tests {
    use super::{mock_outcome, split_outcome_marker};

    #[test]
    fn the_mock_reports_the_outcome_a_workflow_step_asks_for() {
        let system = "Goal\n\nOUTCOME: <pass | fail>\n\nThe platform reads that line.";
        assert_eq!(mock_outcome(system, None, 1).as_deref(), Some("pass"));
        assert_eq!(
            mock_outcome(system, Some("fail,pass"), 1).as_deref(),
            Some("fail")
        );
        assert_eq!(
            mock_outcome(system, Some("fail,pass"), 2).as_deref(),
            Some("pass")
        );
        assert_eq!(
            mock_outcome(system, Some("fail,pass"), 5).as_deref(),
            Some("pass")
        );
        assert_eq!(
            mock_outcome(system, Some("nonsense"), 1).as_deref(),
            Some("pass")
        );
        assert_eq!(mock_outcome("No directive", Some("pass"), 1), None);
        let (task, marker) = split_outcome_marker("Ship it [outcome:fail,pass] now");
        assert_eq!(task, "Ship it  now");
        assert_eq!(marker.as_deref(), Some("fail,pass"));
        assert_eq!(split_outcome_marker("plain").1, None);
    }
}
