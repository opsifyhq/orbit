//! Agent Team workflow runs (#9).
//!
//! The rules live in `orbit_domain::workflow`: [`plan`] reads the steps a run has created
//! and says which steps start now and whether the run is over. This module is the part
//! that touches the database: it records how each step ended, creates the executions the
//! plan asks for and finishes the run. It never looks at the work itself; the only thing
//! it reads from a step's answer is the `OUTCOME:` line the step was told to end with.
//!
//! Everything here runs under the per-run advance lease (see `team_runs::advance`),
//! and every write is conditional or idempotent, so a tick that dies half-way is simply
//! repeated: the plan is recomputed from the steps that exist.

use serde_json::Value;

use orbit_domain::{
    final_steps, outcome_directive, parse_outcome, plan, without_line_naming, without_outcome_line,
    WorkflowActivation, WorkflowDefinition, WorkflowNode, WorkflowStepState, WorkflowStepStatus,
    WorkflowVerdict,
};
use orbit_store::{TeamRun, TeamStep};

use crate::error::ApiError;
use crate::state::AppState;
use crate::team_runs::{
    announce_cancel, auto_launch_step, execution_error_message, fail_run_after_launch_error,
    finalize_run, is_temporary_limit, launch_missing_worker, start_step_with, step_has_work,
    FirstSteps, StepStart, TeamDefinition, TeamModelOverride, WorkflowStepStart,
    ADVANCE_LEASE_SECS, LIMITED_STEP_RETRY_WINDOW_SECS, START_STEP_RETRY_WINDOW_SECS,
};

/// The configured context for one workflow step: the team goal, what this step is for
/// and, when the step has outcomes, how to report one.
pub(crate) fn step_goal(goal: &str, node: &WorkflowNode) -> String {
    let mut out = goal.trim().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&format!("Your step in this workflow: {}", node.name));
    if !node.instructions.is_empty() {
        out.push_str("\n\n");
        out.push_str(&node.instructions);
    }
    if let Some(directive) = outcome_directive(&node.outcomes) {
        out.push_str("\n\n");
        out.push_str(&directive);
    }
    if let Some(schema) = &node.output_schema {
        out.push_str("\n\n");
        out.push_str(&orbit_domain::workflow::data_directive(schema));
    }
    out
}

/// The object a settled step hands on (#610): what it reported through the broker,
/// when that report routed it and the object is still what the run's schema for the
/// step describes. `None` for every other step.
fn handed_data(workflow: &WorkflowDefinition, step: &TeamStep) -> Option<Value> {
    let schema = step
        .node_id
        .as_deref()
        .and_then(|id| workflow.node(id))
        .and_then(|node| node.output_schema.as_ref())?;
    let by_tool = step.reported_via.as_deref()
        == Some(orbit_contracts::step_result::ReportedVia::Tool.as_str());
    step.reported_data
        .as_ref()
        .filter(|_| by_tool && step.status == "succeeded")
        .filter(|data| orbit_domain::step_data::check_data(schema, data).is_ok())
        .cloned()
}

/// One value for the data of several steps: the object itself when one step handed
/// over, otherwise an object keyed by step name (`null` for a step without data).
/// `None` when no step handed on data.
fn combined_data(workflow: &WorkflowDefinition, steps: &[&TeamStep]) -> Option<Value> {
    match steps {
        [] => None,
        [only] => handed_data(workflow, only),
        many => {
            let each: Vec<(String, Option<Value>)> = many
                .iter()
                .map(|step| (step.name.clone(), handed_data(workflow, step)))
                .collect();
            each.iter().any(|(_, data)| data.is_some()).then(|| {
                Value::Object(
                    each.into_iter()
                        .map(|(name, data)| (name, data.unwrap_or(Value::Null)))
                        .collect(),
                )
            })
        }
    }
}

/// The artifacts a step hands on (#740): what its execution stored under a name
/// and kind its node declares, and that is not revoked. Empty for a step that did
/// not succeed.
pub(crate) async fn handed_artifacts(
    state: &AppState,
    workflow: &WorkflowDefinition,
    step: &TeamStep,
) -> anyhow::Result<Vec<orbit_contracts::artifact::HandedArtifact>> {
    use orbit_contracts::artifact::{ArtifactKind, ArtifactRef, HandedArtifact};
    let declared = step
        .node_id
        .as_deref()
        .and_then(|id| workflow.node(id))
        .map(|node| node.artifacts.as_slice())
        .unwrap_or_default();
    let Some(execution) = step
        .execution_id
        .filter(|_| step.status == "succeeded" && !declared.is_empty())
    else {
        return Ok(Vec::new());
    };
    let stored = state
        .store
        .list_execution_artifacts(step.org_id, execution)
        .await?;
    Ok(stored
        .into_iter()
        .filter(|artifact| artifact.revoked_at.is_none())
        .filter(|artifact| {
            declared
                .iter()
                .any(|d| d.name == artifact.name && d.kind == artifact.kind)
        })
        .filter_map(|artifact| {
            Some(HandedArtifact {
                artifact: ArtifactRef {
                    id: artifact.id,
                    name: artifact.name,
                    kind: ArtifactKind::parse(&artifact.kind)?,
                    version: u16::try_from(artifact.version).ok()?,
                    digest: artifact.digest,
                    size: artifact.size_bytes,
                },
                step: step.name.clone(),
            })
        })
        .collect())
}

/// The steps that handed over to `step`: the ones its own deliveries name, by
/// their index in the run. An earlier try of the same workflow step, a sibling
/// branch and a step further back are not among them.
pub(crate) fn sources_of<'a>(steps: &'a [TeamStep], step: &TeamStep) -> Vec<&'a TeamStep> {
    let tokens: Vec<orbit_domain::workflow::WorkflowToken> =
        serde_json::from_value(step.activated_by.clone()).unwrap_or_default();
    tokens
        .iter()
        .filter_map(|token| token.step)
        .filter_map(|index| steps.iter().find(|other| other.step_index == index))
        .collect()
}

/// One value for the artifacts of several steps: a list after one step, lists by
/// step name after several. `None` when no step handed on an artifact.
async fn combined_artifacts(
    state: &AppState,
    workflow: &WorkflowDefinition,
    steps: &[&TeamStep],
) -> anyhow::Result<Option<Value>> {
    let mut each = Vec::with_capacity(steps.len());
    for step in steps {
        each.push((
            step.name.clone(),
            handed_artifacts(state, workflow, step).await?,
        ));
    }
    if each.iter().all(|(_, handed)| handed.is_empty()) {
        return Ok(None);
    }
    Ok(Some(match each.as_slice() {
        [(_, only)] => serde_json::to_value(only)?,
        _ => Value::Object(
            each.into_iter()
                .map(|(name, handed)| Ok((name, serde_json::to_value(handed)?)))
                .collect::<anyhow::Result<_>>()?,
        ),
    }))
}

/// The declared artifacts a succeeded step did not store, or that were revoked.
async fn missing_artifacts(
    state: &AppState,
    workflow: &WorkflowDefinition,
    step: &TeamStep,
    execution: uuid::Uuid,
) -> anyhow::Result<Vec<String>> {
    let Some(node) = step.node_id.as_deref().and_then(|id| workflow.node(id)) else {
        return Ok(Vec::new());
    };
    if node.artifacts.is_empty() {
        return Ok(Vec::new());
    }
    let stored = state
        .store
        .list_execution_artifacts(step.org_id, execution)
        .await?;
    Ok(node
        .artifacts
        .iter()
        .filter(|declared| {
            !stored.iter().any(|artifact| {
                artifact.revoked_at.is_none()
                    && artifact.name == declared.name
                    && artifact.kind == declared.kind
            })
        })
        .map(|declared| format!("'{}' ({})", declared.name, declared.kind))
        .collect())
}

fn states(steps: &[TeamStep]) -> Vec<WorkflowStepState> {
    steps
        .iter()
        .map(|step| WorkflowStepState {
            index: step.step_index,
            node_id: step.node_id.clone().unwrap_or_default(),
            status: WorkflowStepStatus::parse(&step.status),
            outcome: step.outcome.clone(),
            activated_by: serde_json::from_value(step.activated_by.clone()).unwrap_or_default(),
        })
        .collect()
}

/// The answer text of an execution output: `text` for real harnesses, `summary` for the
/// mock one.
fn answer_text(output: Option<&Value>) -> &str {
    let Some(output) = output else { return "" };
    output
        .as_str()
        .or_else(|| output.get("text").and_then(Value::as_str))
        .or_else(|| output.get("summary").and_then(Value::as_str))
        .unwrap_or("")
}

/// One value for the outputs of several steps: the output itself when there is one,
/// otherwise an object keyed by step name.
fn combined_output(workflow: &WorkflowDefinition, steps: &[&TeamStep]) -> Option<Value> {
    match steps {
        [] => None,
        [only] => handed_on(workflow, only),
        many => Some(Value::Object(
            many.iter()
                .map(|step| {
                    (
                        step.name.clone(),
                        handed_on(workflow, step).unwrap_or(Value::Null),
                    )
                })
                .collect(),
        )),
    }
}

/// A step's output as the next step receives it: without the `OUTCOME:` line a step with
/// outcomes ends its answer with. The stored output keeps the line.
///
/// A step routed by its report through the broker (#610) may still have written a
/// line, and that line may name another of its labels. Any such line is left out: the
/// next step must not read an outcome that did not route the workflow.
fn handed_on(workflow: &WorkflowDefinition, step: &TeamStep) -> Option<Value> {
    let mut output = step.output.clone()?;
    let Some(outcome) = step.outcome.as_deref() else {
        return Some(output);
    };
    // Routed by a report through the broker, or by a person's choice: not by a line.
    let by_tool = step
        .reported_via
        .as_deref()
        .is_some_and(|via| via != orbit_contracts::step_result::ReportedVia::Text.as_str());
    let declared = step
        .node_id
        .as_deref()
        .and_then(|id| workflow.node(id))
        .map(|node| node.outcomes.as_slice())
        .filter(|_| by_tool);
    let strip = |text: &str| match declared {
        Some(labels) => without_line_naming(text, labels),
        None => without_outcome_line(text, outcome),
    };
    match &mut output {
        Value::String(text) => *text = strip(text),
        Value::Object(fields) => {
            for key in ["text", "summary"] {
                if let Some(Value::String(text)) = fields.get_mut(key) {
                    *text = strip(text);
                    break;
                }
            }
        }
        _ => {}
    }
    Some(output)
}

async fn is_terminal(state: &AppState, execution_id: uuid::Uuid) -> anyhow::Result<bool> {
    let status = state.store.execution_status(None, execution_id).await?;
    Ok(status.is_some_and(|status| status.is_terminal()))
}

/// Whether advancing the run can change anything: a running step's execution ended or
/// never got its worker, a step is due to start, or the run is over.
pub(crate) async fn has_work(
    state: &AppState,
    run: &TeamRun,
    definition: &TeamDefinition,
    workflow: &WorkflowDefinition,
) -> anyhow::Result<bool> {
    let steps = state.store.list_team_steps(run.id).await?;
    for step in steps.iter().filter(|step| step.status == "running") {
        if step_has_work(state, Some(definition), step).await? {
            return Ok(true);
        }
    }
    // A step parked for a person waits a bounded time, then fails as it used to.
    let overdue = chrono::Utc::now() - chrono::Duration::hours(i64::from(PARKED_STEP_HOURS));
    if steps.iter().any(|step| {
        step.status == orbit_domain::workflow::STEP_NEEDS_ATTENTION
            && step.finished_at.is_some_and(|parked| parked < overdue)
    }) {
        return Ok(true);
    }
    let plan = plan(workflow, &states(&steps));
    Ok(!plan.start.is_empty() || plan.verdict != WorkflowVerdict::Running)
}

/// How long a step waits for a person before it fails with the reason it was parked
/// for (#610). The run is live all that time: a schedule of the same team skips its
/// ticks and a queue item stays claimed, so the wait has an end.
pub(crate) const PARKED_STEP_HOURS: i32 = 24;

/// What a step that cannot be routed becomes: parked for a person where its failure
/// would end the run, failed where a line handles the failure (as before #610).
fn unrouted(workflow: &WorkflowDefinition, step: &TeamStep) -> &'static str {
    match step.node_id.as_deref() {
        Some(node) if orbit_domain::workflow::parks_without_outcome(workflow, node) => {
            orbit_domain::workflow::STEP_NEEDS_ATTENTION
        }
        _ => "failed",
    }
}

/// The outcome that routes a step that succeeded, and how it was obtained. The
/// stored report is checked against the step's labels once more: it is only used when
/// the run still declares it.
fn routed_outcome(
    step: &TeamStep,
    answer: &str,
    declared: &[String],
) -> Option<(String, orbit_contracts::step_result::ReportedVia)> {
    use orbit_contracts::step_result::{declared_label, ReportedVia};
    step.reported_outcome
        .as_deref()
        .and_then(|reported| declared_label(declared, reported).ok())
        .map(|outcome| (outcome, ReportedVia::Tool))
        .or_else(|| parse_outcome(answer, declared).map(|outcome| (outcome, ReportedVia::Text)))
}

/// Record how each running step ended, once its execution is terminal. Returns whether
/// any step changed.
async fn settle(
    state: &AppState,
    workflow: &WorkflowDefinition,
    steps: &[TeamStep],
) -> anyhow::Result<bool> {
    let mut changed = false;
    for step in steps.iter().filter(|step| step.status == "running") {
        let Some(execution_id) = step.execution_id else {
            continue;
        };
        if !is_terminal(state, execution_id).await? {
            continue;
        }
        let execution = state.store.get_execution_by_id(execution_id).await?;
        let node = step.node_id.as_deref().and_then(|id| workflow.node(id));
        let declared = node
            .map(|node| node.outcomes.as_slice())
            .unwrap_or_default();
        let schema = node.and_then(|node| node.output_schema.as_ref());
        // The step as it is now that its execution has ended. `steps` was read before
        // the execution was, and a report is accepted until the execution ends, so one
        // may have been stored in between. None can be stored after this read.
        let current = state.store.team_step_by_execution(execution_id).await?;
        let step = current
            .as_ref()
            .filter(|now| now.id == step.id)
            .unwrap_or(step);
        // A report never rescues an execution: only a step that succeeded has an
        // outcome. What it reported through the broker wins (#610); the `OUTCOME:`
        // line of its answer is read when it reported nothing that way, as before.
        let (status, outcome, error) = if execution.status != "succeeded" {
            ("failed", None, Some(execution_error_message(&execution)))
        } else if declared.is_empty() {
            ("succeeded", None, None)
        } else {
            match routed_outcome(step, answer_text(execution.output.as_ref()), declared) {
                // A step that hands on data reports it with the outcome through the
                // broker. One that named its outcome only in its answer has no data
                // for the next step, and the next step is never handed nothing as if
                // that were what the step said: the step counts as failed.
                Some((_, via))
                    if schema.is_some_and(|schema| {
                        via != orbit_contracts::step_result::ReportedVia::Tool
                            || !step.reported_data.as_ref().is_some_and(|data| {
                                orbit_domain::step_data::check_data(schema, data).is_ok()
                            })
                    }) =>
                {
                    (
                        unrouted(workflow, step),
                        None,
                        Some(
                            "the step finished without the data it hands on; it is reported with the outcome by calling the report_outcome tool"
                                .to_string(),
                        ),
                    )
                }
                Some(outcome) => ("succeeded", Some(outcome), None),
                // The step cannot be routed. A "failed" line from this step still
                // handles it; without one it waits for a person instead of failing
                // the run, because its work may already have had effects.
                None => (
                    unrouted(workflow, step),
                    None,
                    Some(format!(
                        "the step finished without reporting an outcome (expected one of: {})",
                        declared.join(", ")
                    )),
                ),
            }
        };
        // A step that declares artifacts hands them on (#740). One that succeeded
        // without them, or whose artifact was revoked, has nothing for the next
        // step, and the next step is not started as if it had: the step is not
        // routed on, exactly as a step without its data is not.
        let (status, outcome, error) = if status == "succeeded" {
            let missing = missing_artifacts(state, workflow, step, execution_id).await?;
            if missing.is_empty() {
                (status, outcome, error)
            } else {
                (
                    unrouted(workflow, step),
                    None,
                    Some(format!(
                        "the step finished without the artifacts it hands on: {}; they are stored by calling the store_artifact tool",
                        missing.join(", ")
                    )),
                )
            }
        } else {
            (status, outcome, error)
        };
        let (outcome, via) = match outcome {
            Some((outcome, via)) => (Some(outcome), Some(via.as_str())),
            None => (None, None),
        };
        changed |= state
            .store
            .finish_team_step_with_outcome(
                step.id,
                status,
                execution.output.as_ref(),
                error.as_deref(),
                outcome.as_deref(),
                via,
            )
            .await?
            .is_some();
    }
    Ok(changed)
}

async fn cancel_live_executions(state: &AppState, run: &TeamRun) {
    match state
        .store
        .request_team_run_cancel(run.org_id, run.id)
        .await
    {
        Ok(cancelled) => announce_cancel(state, run.org_id, &cancelled).await,
        Err(error) => {
            tracing::warn!(%error, run_id = %run.id, "failed to stop executions of an ended workflow run")
        }
    }
    if let Err(error) = state
        .store
        .close_running_team_steps(run.id, "cancelled", Some("stopped because the run ended"))
        .await
    {
        tracing::warn!(%error, run_id = %run.id, "failed to close steps of an ended workflow run");
    }
}

async fn start_activation(
    state: &AppState,
    run: &TeamRun,
    definition: &TeamDefinition,
    workflow: &WorkflowDefinition,
    steps: &[TeamStep],
    activation: &WorkflowActivation,
    step_index: i32,
) -> Result<TeamStep, ApiError> {
    let node = workflow
        .node(&activation.node_id)
        .ok_or_else(|| ApiError::internal("workflow step is missing from the run definition"))?;
    // What the step receives: the output of the step that handed over, or of each of
    // them (by step name) when several did.
    let sources: Vec<&TeamStep> = activation
        .tokens
        .iter()
        .filter_map(|token| token.step)
        .filter_map(|index| steps.iter().find(|step| step.step_index == index))
        .collect();
    let previous = combined_output(workflow, &sources);
    let previous_data = combined_data(workflow, &sources);
    let previous_artifacts = combined_artifacts(state, workflow, &sources)
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    let model_override = node
        .model
        .as_ref()
        .map(|model| TeamModelOverride {
            provider: model.provider.clone(),
            model: model.model.clone(),
            management: model.management.clone(),
        })
        .or_else(|| definition.model.clone());
    start_step_with(
        state,
        run,
        definition,
        StepStart {
            step_index: step_index as usize,
            agent_id: node.agent_id,
            model_override,
            previous_output: previous.as_ref(),
            workflow: Some(WorkflowStepStart {
                node,
                attempt: activation.attempt,
                activated_by: serde_json::to_value(&activation.tokens).unwrap_or_default(),
                previous_data,
                previous_artifacts,
            }),
        },
    )
    .await
}

/// Start a new run's first steps. Takes the advance lease so the background loop cannot
/// start the same steps at the same moment. The loop may have started them already (a
/// workflow run without steps counts as work for it), so this plans from the steps that
/// exist and reports only the ones it created itself as `started`.
pub(crate) async fn start_run(
    state: &AppState,
    run: &TeamRun,
    definition: &TeamDefinition,
    workflow: &WorkflowDefinition,
) -> Result<FirstSteps, ApiError> {
    let Some((_, lease)) = state
        .store
        .claim_team_run_advance(run.id, ADVANCE_LEASE_SECS)
        .await?
    else {
        return Ok(FirstSteps {
            started: Vec::new(),
        });
    };
    let result = async {
        let steps = state.store.list_team_steps(run.id).await?;
        let mut started = Vec::new();
        let first_index = steps
            .iter()
            .map(|step| step.step_index + 1)
            .max()
            .unwrap_or(0);
        let activations = plan(workflow, &states(&steps)).start;
        for (offset, activation) in activations.iter().enumerate() {
            let step = start_activation(
                state,
                run,
                definition,
                workflow,
                &steps,
                activation,
                first_index + offset as i32,
            )
            .await?;
            started.push(step);
        }
        Ok(FirstSteps { started })
    }
    .await;
    if let Err(error) = state.store.release_team_run_advance(run.id, lease).await {
        tracing::warn!(%error, run_id = %run.id, "failed to release team run advance lease");
    }
    result
}

/// Move a workflow run forward. Called with the advance lease held.
pub(crate) async fn advance(
    state: &AppState,
    run: &TeamRun,
    definition: &TeamDefinition,
    workflow: &WorkflowDefinition,
) -> anyhow::Result<()> {
    let mut steps = state.store.list_team_steps(run.id).await?;
    // A lost worker may have had side effects, so nothing runs after its step, not even over
    // a "failed" line, whichever path sees the ended run first.
    if let Some(lost) = state
        .store
        .team_run_execution_failed_with(run.id, &crate::team_runs::ended_without_retry_codes())
        .await?
        .filter(|lost| {
            steps.iter().any(|step| {
                step.execution_id == Some(lost.id)
                    && matches!(step.status.as_str(), "running" | "failed")
            })
        })
    {
        return crate::team_runs::fail_team_run_for_execution(state, &lost).await;
    }
    let expired = state
        .store
        .expire_parked_team_steps(run.id, PARKED_STEP_HOURS)
        .await?;
    if settle(state, workflow, &steps).await? || expired > 0 {
        steps = state.store.list_team_steps(run.id).await?;
    }
    // What still needs the loop here is a step without its worker: the ended ones settled.
    for step in steps.iter().filter(|step| step.status == "running") {
        if step_has_work(state, Some(definition), step).await?
            && !launch_missing_worker(state, run, definition, step).await?
        {
            return Ok(());
        }
    }
    let step_states = states(&steps);
    let plan = plan(workflow, &step_states);
    match plan.verdict {
        WorkflowVerdict::Succeeded => {
            let finals = final_steps(workflow, &step_states);
            let outputs: Vec<&TeamStep> = steps
                .iter()
                .filter(|step| finals.contains(&step.step_index))
                .collect();
            let output = combined_output(workflow, &outputs);
            return finalize_run(state, run, "succeeded", output.as_ref(), None).await;
        }
        WorkflowVerdict::Failed(failure) => {
            // Other branches may still be working; the run is over, so stop them.
            cancel_live_executions(state, run).await;
            let failed = failure
                .step
                .and_then(|index| steps.iter().find(|step| step.step_index == index));
            let message = match failed {
                Some(step) => format!(
                    "step '{}' finished with {}",
                    step.name,
                    step.error.as_deref().unwrap_or("failure")
                ),
                None => failure.message,
            };
            return finalize_run(
                state,
                run,
                "failed",
                failed.and_then(|step| step.output.as_ref()),
                Some(&message),
            )
            .await;
        }
        WorkflowVerdict::Running => {}
    }

    let mut next_index = steps
        .iter()
        .map(|step| step.step_index + 1)
        .max()
        .unwrap_or(0);
    for activation in &plan.start {
        let name = workflow
            .node(&activation.node_id)
            .map(|node| node.name.as_str())
            .unwrap_or(&activation.node_id);
        let error = match start_activation(
            state, run, definition, workflow, &steps, activation, next_index,
        )
        .await
        {
            Ok(created) => {
                next_index += 1;
                if let Err(error) = auto_launch_step(state, run, definition, &created, None).await {
                    fail_run_after_launch_error(state, run, &created, &error).await;
                    return Ok(());
                }
                continue;
            }
            Err(error) => error,
        };
        // Same policy as a pipeline's next step: a refusal fails the run, a limit that
        // clears by itself is waited for, anything else is retried for a while.
        let limited = is_temporary_limit(&error);
        if error.status.is_client_error() && !limited {
            cancel_live_executions(state, run).await;
            return crate::preflight::fail_team_run(state, run, &error).await;
        }
        // Waiting is counted from the moment the step could have started.
        let since = activation
            .tokens
            .iter()
            .filter_map(|token| token.step)
            .filter_map(|index| steps.iter().find(|step| step.step_index == index))
            .filter_map(|step| step.finished_at)
            .max()
            .unwrap_or(run.created_at);
        let waited = (chrono::Utc::now() - since).num_seconds();
        let window = if limited {
            LIMITED_STEP_RETRY_WINDOW_SECS
        } else {
            START_STEP_RETRY_WINDOW_SECS
        };
        if waited >= window {
            cancel_live_executions(state, run).await;
            let message = format!("could not start step '{name}': {}", error.message);
            return finalize_run(state, run, "failed", None, Some(&message)).await;
        }
        if limited {
            tracing::debug!(run_id = %run.id, step = name, reason = %error.message, "workflow step waits for a limit");
            continue;
        }
        return Err(anyhow::anyhow!(error.message));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(outcomes: &[&str], instructions: &str) -> WorkflowNode {
        WorkflowNode {
            id: "test".into(),
            name: "Run the tests".into(),
            agent_id: uuid::Uuid::nil(),
            instructions: instructions.into(),
            outcomes: outcomes.iter().map(|o| o.to_string()).collect(),
            output_schema: None,
            artifacts: Vec::new(),
            max_runs: None,
            model: None,
            position: None,
        }
    }

    #[test]
    fn a_step_goal_keeps_the_team_goal_and_adds_the_step() {
        let goal = step_goal("Ship the fix.", &node(&["pass", "fail"], "Run cargo test."));
        assert!(goal.starts_with("Ship the fix.\n\nYour step in this workflow: Run the tests"));
        assert!(goal.contains("Run cargo test."));
        assert!(goal.contains("OUTCOME: <pass | fail>"));
        let plain = step_goal("", &node(&[], ""));
        assert_eq!(plain, "Your step in this workflow: Run the tests");
    }

    #[test]
    fn the_answer_is_read_from_text_or_summary() {
        assert_eq!(answer_text(Some(&json!({ "text": "a" }))), "a");
        assert_eq!(answer_text(Some(&json!({ "summary": "b" }))), "b");
        assert_eq!(answer_text(Some(&json!("c"))), "c");
        assert_eq!(answer_text(Some(&json!({ "other": 1 }))), "");
        assert_eq!(answer_text(None), "");
    }
}
