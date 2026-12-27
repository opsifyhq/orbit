//! Agent Team workflows: a graph of agent steps instead of a fixed line.
//!
//! A workflow is a set of **steps** (each runs one agent as a normal execution) joined by
//! **lines**. A line carries a condition; when a step finishes, every line whose condition
//! matches hands the work to the step it points at. That gives branching (different lines
//! for different results), parallel work (several lines match at once), joins (a step
//! with several incoming lines) and loops (a line that points back), with a limit on how
//! often one step may run.
//!
//! This module is pure. It validates a definition and, given the steps a run has created
//! so far, decides what happens next ([`plan`]). The control plane persists the steps and
//! creates the executions; it never reasons about the work itself, so every condition
//! here is deterministic: the execution's status, or an outcome label the agent reported.
//!
//! ## When a step starts
//!
//! A finished step *delivers* on each matching line. A step that has deliveries waiting
//! starts as soon as no step that is still busy could deliver more to it; it then takes
//! everything that is waiting. So a step after two parallel branches waits for both, a
//! step after an either/or branch does not wait for the branch that was not taken, and a
//! loop simply delivers to an earlier step again.
//!
//! ## When a run ends
//!
//! - **Failed** when a step fails and no line handles the failure, or when a step would
//!   run more often than its limit.
//! - **Succeeded** when nothing is running and nothing is waiting.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ValidationIssue;

/// The reserved id that lines leave from to mark where a run begins.
pub const WORKFLOW_START: &str = "start";
/// Team mode that runs a workflow.
pub const WORKFLOW_MODE: &str = "workflow";
pub const WORKFLOW_MAX_NODES: usize = 30;
pub const WORKFLOW_MAX_EDGES: usize = 120;
/// How often one step may run in one run, unless the step says otherwise.
pub const WORKFLOW_DEFAULT_MAX_RUNS: u32 = 3;
pub const WORKFLOW_MAX_RUNS_LIMIT: u32 = 10;
/// Upper bound on the steps one run may create, whatever the per-step limits allow.
pub const WORKFLOW_MAX_STEPS_PER_RUN: usize = 100;
const MAX_OUTCOMES: usize = 8;
const MAX_NAME_CHARS: usize = 60;
const MAX_INSTRUCTION_CHARS: usize = 4_000;

/// When a line hands work on.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowWhen {
    /// The step finished, whatever the result.
    Always,
    /// The step's execution succeeded.
    #[default]
    Success,
    /// The step's execution failed. A line like this handles the failure, so the run goes on.
    Failure,
    /// The step succeeded and reported the outcome named in `outcome`.
    Outcome,
}

/// A model override for one step. Same shape as the team-level override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowModel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management: Option<String>,
}

/// Where a step sits on the canvas. Presentation only; the engine ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct WorkflowPosition {
    pub x: f64,
    pub y: f64,
}

/// One step of a workflow: an agent and what it should do here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowNode {
    /// Stable id inside the workflow (lower-case letters, digits, `-` and `_`).
    pub id: String,
    pub name: String,
    pub agent_id: Uuid,
    /// What this step should do, added to the team goal for this step only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    /// Outcome labels the agent chooses from when it finishes, such as `pass` and `fail`.
    /// Empty when the step has no outcome lines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<String>,
    /// The shape of a small object this step hands to the steps after it, reported
    /// with its outcome through the `report_outcome` tool. A closed subset of
    /// JSON Schema. A step with a schema needs outcomes, and counts as failed when it succeeds without reporting the object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub output_schema: Option<serde_json::Value>,
    /// The typed artifacts this step stores for the steps after it (#740): at most
    /// four, each with a name and a kind. The step's broker serves `store_artifact`
    /// for exactly these, and a step that succeeds without all of them is not
    /// routed on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<StepArtifact>,
    /// How often this step may run in one run. Only matters inside a loop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<WorkflowModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<WorkflowPosition>,
}

/// The kinds of typed artifact (ADR 0029). `orbit_contracts::artifact` has the
/// schema of each; the list is here so a team's definition can be checked.
pub const ARTIFACT_KINDS: [&str; 5] = [
    "finding_set",
    "inventory",
    "report",
    "plan",
    "verification_result",
];

/// The most artifacts one step may declare.
pub const MAX_STEP_ARTIFACTS: usize = 4;

/// Whether `name` may name an artifact within its execution: 1 to 64 of `a-z`,
/// `0-9`, `-` and `_`, starting with a letter or digit.
pub fn valid_artifact_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// One artifact a step declares it stores.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepArtifact {
    /// Its name within the step's execution.
    pub name: String,
    /// `finding_set`, `inventory`, `report`, `plan` or `verification_result`.
    pub kind: String,
}

impl WorkflowNode {
    pub fn max_runs(&self) -> u32 {
        self.max_runs.unwrap_or(WORKFLOW_DEFAULT_MAX_RUNS)
    }
}

/// A line from one step (or from `start`) to another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowEdge {
    pub id: String,
    /// A step id, or `start`.
    pub from: String,
    pub to: String,
    /// Ignored on lines that leave `start`.
    #[serde(default)]
    pub when: WorkflowWhen,
    /// The outcome label, when `when` is `outcome`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinition {
    pub nodes: Vec<WorkflowNode>,
    #[serde(default)]
    pub edges: Vec<WorkflowEdge>,
}

fn is_slug(value: &str, max: usize) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && value.len() <= max
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

impl WorkflowDefinition {
    pub fn node(&self, id: &str) -> Option<&WorkflowNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// The agents the workflow uses, each once, in step order.
    pub fn agent_ids(&self) -> Vec<Uuid> {
        let mut seen = HashSet::new();
        self.nodes
            .iter()
            .filter(|node| seen.insert(node.agent_id))
            .map(|node| node.agent_id)
            .collect()
    }

    /// Steps reachable from each step by following one or more lines.
    fn reach(&self) -> HashMap<&str, HashSet<&str>> {
        let mut next: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in &self.edges {
            if edge.from != WORKFLOW_START {
                next.entry(edge.from.as_str())
                    .or_default()
                    .push(edge.to.as_str());
            }
        }
        let mut reach = HashMap::new();
        for node in &self.nodes {
            let mut seen: HashSet<&str> = HashSet::new();
            let mut stack: Vec<&str> = next.get(node.id.as_str()).cloned().unwrap_or_default();
            while let Some(current) = stack.pop() {
                if seen.insert(current) {
                    stack.extend(next.get(current).into_iter().flatten().copied());
                }
            }
            reach.insert(node.id.as_str(), seen);
        }
        reach
    }

    /// Check the definition. Paths are relative to the team body (`workflow.…`).
    pub fn validate(&self) -> Vec<ValidationIssue> {
        let mut issues = Vec::new();
        if self.nodes.is_empty() {
            issues.push(ValidationIssue::new(
                "workflow.nodes",
                "a workflow needs at least one step",
            ));
            return issues;
        }
        if self.nodes.len() > WORKFLOW_MAX_NODES {
            issues.push(ValidationIssue::new(
                "workflow.nodes",
                format!("a workflow can have at most {WORKFLOW_MAX_NODES} steps"),
            ));
        }
        if self.edges.len() > WORKFLOW_MAX_EDGES {
            issues.push(ValidationIssue::new(
                "workflow.edges",
                format!("a workflow can have at most {WORKFLOW_MAX_EDGES} lines"),
            ));
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for (index, node) in self.nodes.iter().enumerate() {
            let path = |field: &str| format!("workflow.nodes[{index}].{field}");
            if node.id == WORKFLOW_START || !is_slug(&node.id, 40) {
                issues.push(ValidationIssue::new(
                    path("id"),
                    "use up to 40 lower-case letters, digits, '-' or '_'; 'start' is reserved",
                ));
            } else if !ids.insert(node.id.as_str()) {
                issues.push(ValidationIssue::new(
                    path("id"),
                    format!("step id '{}' is used twice", node.id),
                ));
            }
            let name = node.name.trim();
            if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
                issues.push(ValidationIssue::new(
                    path("name"),
                    format!("a step needs a name of at most {MAX_NAME_CHARS} characters"),
                ));
            } else if !names.insert(name.to_lowercase()) {
                issues.push(ValidationIssue::new(
                    path("name"),
                    format!("two steps are called '{name}'"),
                ));
            }
            if node.instructions.chars().count() > MAX_INSTRUCTION_CHARS {
                issues.push(ValidationIssue::new(
                    path("instructions"),
                    format!("at most {MAX_INSTRUCTION_CHARS} characters"),
                ));
            }
            if node.outcomes.len() > MAX_OUTCOMES {
                issues.push(ValidationIssue::new(
                    path("outcomes"),
                    format!("a step can have at most {MAX_OUTCOMES} outcomes"),
                ));
            }
            let mut outcomes = HashSet::new();
            for outcome in &node.outcomes {
                if !is_slug(outcome, 32) {
                    issues.push(ValidationIssue::new(
                        path("outcomes"),
                        format!("outcome '{outcome}' must be up to 32 lower-case letters, digits, '-' or '_'"),
                    ));
                } else if !outcomes.insert(outcome.as_str()) {
                    issues.push(ValidationIssue::new(
                        path("outcomes"),
                        format!("outcome '{outcome}' is listed twice"),
                    ));
                }
            }
            if let Some(schema) = &node.output_schema {
                if node.outcomes.is_empty() {
                    issues.push(ValidationIssue::new(
                        path("outputSchema"),
                        "a step that hands on data needs at least one outcome: the data is reported with it",
                    ));
                }
                if let Err(reason) = crate::step_data::check_schema(schema) {
                    issues.push(ValidationIssue::new(path("outputSchema"), reason));
                }
            }
            if node.artifacts.len() > MAX_STEP_ARTIFACTS {
                issues.push(ValidationIssue::new(
                    path("artifacts"),
                    format!("a step can declare at most {MAX_STEP_ARTIFACTS} artifacts"),
                ));
            }
            let mut names = HashSet::new();
            for artifact in &node.artifacts {
                if !valid_artifact_name(&artifact.name) {
                    issues.push(ValidationIssue::new(
                        path("artifacts"),
                        format!(
                            "artifact name '{}' must be 1 to 64 lower-case letters, digits, '-' or '_', starting with a letter or digit",
                            artifact.name
                        ),
                    ));
                } else if !names.insert(artifact.name.as_str()) {
                    issues.push(ValidationIssue::new(
                        path("artifacts"),
                        format!("artifact '{}' is declared twice", artifact.name),
                    ));
                }
                if !ARTIFACT_KINDS.contains(&artifact.kind.as_str()) {
                    issues.push(ValidationIssue::new(
                        path("artifacts"),
                        format!(
                            "'{}' is not an artifact kind (one of: {})",
                            artifact.kind,
                            ARTIFACT_KINDS.join(", ")
                        ),
                    ));
                }
            }
            if node
                .max_runs
                .is_some_and(|runs| !(1..=WORKFLOW_MAX_RUNS_LIMIT).contains(&runs))
            {
                issues.push(ValidationIssue::new(
                    path("maxRuns"),
                    format!("must be 1 to {WORKFLOW_MAX_RUNS_LIMIT}"),
                ));
            }
        }
        let mut edge_ids = HashSet::new();
        let mut shapes = HashSet::new();
        let mut entries = Vec::new();
        for (index, edge) in self.edges.iter().enumerate() {
            let path = |field: &str| format!("workflow.edges[{index}].{field}");
            if edge.id.trim().is_empty() || !edge_ids.insert(edge.id.as_str()) {
                issues.push(ValidationIssue::new(
                    path("id"),
                    "every line needs its own id",
                ));
            }
            let from_start = edge.from == WORKFLOW_START;
            let source = self.node(&edge.from);
            if !from_start && source.is_none() {
                issues.push(ValidationIssue::new(
                    path("from"),
                    format!("unknown step '{}'", edge.from),
                ));
            }
            if self.node(&edge.to).is_none() {
                issues.push(ValidationIssue::new(
                    path("to"),
                    format!("unknown step '{}'", edge.to),
                ));
            }
            if from_start {
                entries.push(edge.to.as_str());
                if !shapes.insert((edge.from.as_str(), edge.to.as_str(), None, None)) {
                    issues.push(ValidationIssue::new(
                        path("to"),
                        "this step is already a starting step",
                    ));
                }
                continue;
            }
            match (edge.when, edge.outcome.as_deref()) {
                (WorkflowWhen::Outcome, None) => issues.push(ValidationIssue::new(
                    path("outcome"),
                    "choose the outcome this line follows",
                )),
                (WorkflowWhen::Outcome, Some(outcome)) => {
                    if source.is_some_and(|node| !node.outcomes.iter().any(|o| o == outcome)) {
                        issues.push(ValidationIssue::new(
                            path("outcome"),
                            format!(
                                "step '{}' has no outcome '{outcome}'",
                                source.map(|node| node.name.as_str()).unwrap_or_default()
                            ),
                        ));
                    }
                }
                (_, Some(_)) => issues.push(ValidationIssue::new(
                    path("outcome"),
                    "only a line that follows an outcome can name one",
                )),
                _ => {}
            }
            if !shapes.insert((
                edge.from.as_str(),
                edge.to.as_str(),
                Some(edge.when),
                edge.outcome.as_deref(),
            )) {
                issues.push(ValidationIssue::new(
                    path("to"),
                    "the same line exists twice",
                ));
            }
        }
        if entries.is_empty() {
            issues.push(ValidationIssue::new(
                "workflow.edges",
                "choose at least one starting step",
            ));
        }
        if issues.is_empty() {
            let reach = self.reach();
            let mut reachable: HashSet<&str> = HashSet::new();
            for entry in &entries {
                reachable.insert(entry);
                reachable.extend(reach.get(entry).into_iter().flatten().copied());
            }
            for (index, node) in self.nodes.iter().enumerate() {
                if !reachable.contains(node.id.as_str()) {
                    issues.push(ValidationIssue::new(
                        format!("workflow.nodes[{index}]"),
                        format!(
                            "step '{}' can never run: no line leads to it",
                            node.name.trim()
                        ),
                    ));
                }
            }
        }
        issues
    }
}

/// A delivery: one line that handed work on, and the step that sent it (`None` for `start`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WorkflowToken {
    pub edge: String,
    #[serde(default)]
    pub step: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowStepStatus {
    /// Working, or parked until a person decides ([`STEP_NEEDS_ATTENTION`]): either
    /// way the run waits for it and nothing follows it yet.
    Running,
    Succeeded,
    Failed,
    /// Run again on a person's decision ([`STEP_RETRIED`]). It delivers nothing and
    /// fails nothing, and what started it is free to start its step once more.
    Replaced,
}

/// The stored status of a step whose execution succeeded without the outcome (or the
/// data) the workflow needs to go on, where that would have failed the run (#610). A
/// person chooses the outcome or has the step run again.
pub const STEP_NEEDS_ATTENTION: &str = "needs_attention";
/// The stored status of a parked step a person had run again.
pub const STEP_RETRIED: &str = "retried";

impl WorkflowStepStatus {
    pub fn parse(status: &str) -> Self {
        match status {
            "succeeded" => Self::Succeeded,
            "running" | "pending" | STEP_NEEDS_ATTENTION => Self::Running,
            STEP_RETRIED => Self::Replaced,
            _ => Self::Failed,
        }
    }
}

/// Whether a step of `node_id` that cannot be routed is parked for a person instead
/// of failed: only where its failure would end the run. A step with a line "when it
/// fails" or "always" keeps that line's handling, as before.
pub fn parks_without_outcome(workflow: &WorkflowDefinition, node_id: &str) -> bool {
    !workflow.edges.iter().any(|edge| {
        edge.from == node_id && matches!(edge.when, WorkflowWhen::Failure | WorkflowWhen::Always)
    })
}

/// What the engine needs to know about a step a run has created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowStepState {
    pub index: i32,
    pub node_id: String,
    pub status: WorkflowStepStatus,
    pub outcome: Option<String>,
    pub activated_by: Vec<WorkflowToken>,
}

/// A step to start now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowActivation {
    pub node_id: String,
    /// 1 for the first time the step runs in this run.
    pub attempt: u32,
    /// The deliveries this start takes.
    pub tokens: Vec<WorkflowToken>,
}

/// Why a run failed. `step` is the step that failed, when one did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowFailure {
    pub message: String,
    pub step: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowVerdict {
    /// Steps are running or about to start.
    Running,
    Succeeded,
    Failed(WorkflowFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowPlan {
    pub start: Vec<WorkflowActivation>,
    pub verdict: WorkflowVerdict,
}

fn edge_matches(edge: &WorkflowEdge, step: &WorkflowStepState) -> bool {
    match (edge.when, step.status) {
        (_, WorkflowStepStatus::Running | WorkflowStepStatus::Replaced) => false,
        (WorkflowWhen::Always, _) => true,
        (WorkflowWhen::Success, status) => status == WorkflowStepStatus::Succeeded,
        (WorkflowWhen::Failure, status) => status == WorkflowStepStatus::Failed,
        (WorkflowWhen::Outcome, status) => {
            status == WorkflowStepStatus::Succeeded
                && edge.outcome.is_some()
                && edge.outcome == step.outcome
        }
    }
}

/// The lines a finished step delivered on.
pub fn delivered_edges<'a>(
    workflow: &'a WorkflowDefinition,
    step: &WorkflowStepState,
) -> Vec<&'a WorkflowEdge> {
    workflow
        .edges
        .iter()
        .filter(|edge| edge.from == step.node_id && edge_matches(edge, step))
        .collect()
}

/// Decide what a run does next from the steps it has created so far.
///
/// Pure and repeatable: the same steps always give the same plan, so a control-plane
/// replica that crashed half-way simply plans again.
pub fn plan(workflow: &WorkflowDefinition, steps: &[WorkflowStepState]) -> WorkflowPlan {
    let failed_at = |message: String, step: Option<i32>| WorkflowPlan {
        start: Vec::new(),
        verdict: WorkflowVerdict::Failed(WorkflowFailure { message, step }),
    };
    let failed = |message: String| failed_at(message, None);
    let name = |node_id: &str| {
        workflow
            .node(node_id)
            .map(|node| node.name.trim().to_string())
            .unwrap_or_else(|| node_id.to_string())
    };

    // 1. Everything delivered so far, minus what a step has already taken.
    let mut tokens: BTreeSet<(String, WorkflowToken)> = BTreeSet::new();
    for edge in &workflow.edges {
        if edge.from == WORKFLOW_START {
            tokens.insert((
                edge.to.clone(),
                WorkflowToken {
                    edge: edge.id.clone(),
                    step: None,
                },
            ));
        }
    }
    for step in steps {
        if matches!(
            step.status,
            WorkflowStepStatus::Running | WorkflowStepStatus::Replaced
        ) {
            continue;
        }
        let delivered = delivered_edges(workflow, step);
        // 2. A failure nobody handles ends the run.
        if step.status == WorkflowStepStatus::Failed && delivered.is_empty() {
            return failed_at(
                format!("step '{}' failed", name(&step.node_id)),
                Some(step.index),
            );
        }
        for edge in delivered {
            tokens.insert((
                edge.to.clone(),
                WorkflowToken {
                    edge: edge.id.clone(),
                    step: Some(step.index),
                },
            ));
        }
    }
    // What a replaced step took is waiting again: its step starts once more through
    // the same rules, limits included.
    let taken: HashSet<&WorkflowToken> = steps
        .iter()
        .filter(|step| step.status != WorkflowStepStatus::Replaced)
        .flat_map(|step| step.activated_by.iter())
        .collect();
    let mut waiting: BTreeMap<String, Vec<WorkflowToken>> = BTreeMap::new();
    for (target, token) in tokens {
        if !taken.contains(&token) {
            waiting.entry(target).or_default().push(token);
        }
    }

    let running: HashSet<&str> = steps
        .iter()
        .filter(|step| step.status == WorkflowStepStatus::Running)
        .map(|step| step.node_id.as_str())
        .collect();
    if waiting.is_empty() {
        return WorkflowPlan {
            start: Vec::new(),
            verdict: if running.is_empty() {
                WorkflowVerdict::Succeeded
            } else {
                WorkflowVerdict::Running
            },
        };
    }

    // 3. A waiting step starts once nothing busy can still deliver to it.
    let reach = workflow.reach();
    let reaches = |from: &str, to: &str| reach.get(from).is_some_and(|set| set.contains(to));
    let mut start = Vec::new();
    for (node_id, node_tokens) in &waiting {
        let target = node_id.as_str();
        if running.contains(target) {
            continue;
        }
        let blocked_by_running = running.iter().any(|busy| reaches(busy, target));
        // Two waiting steps on one loop would wait for each other; let both go.
        let blocked_by_waiting = waiting
            .keys()
            .any(|other| other != node_id && reaches(other, target) && !reaches(target, other));
        if blocked_by_running || blocked_by_waiting {
            continue;
        }
        let Some(node) = workflow.node(target) else {
            return failed(format!("the workflow has no step '{target}'"));
        };
        let runs = steps.iter().filter(|step| step.node_id == *node_id).count() as u32;
        if runs >= node.max_runs() {
            return failed(format!(
                "step '{}' was due to run again but reached its limit of {} {}",
                name(target),
                node.max_runs(),
                if node.max_runs() == 1 { "run" } else { "runs" }
            ));
        }
        start.push(WorkflowActivation {
            node_id: node_id.clone(),
            attempt: runs + 1,
            tokens: node_tokens.clone(),
        });
    }
    if steps.len() + start.len() > WORKFLOW_MAX_STEPS_PER_RUN {
        return failed(format!(
            "the run reached the limit of {WORKFLOW_MAX_STEPS_PER_RUN} steps"
        ));
    }
    WorkflowPlan {
        start,
        verdict: WorkflowVerdict::Running,
    }
}

/// The steps whose output is the result of a finished run: succeeded steps that handed
/// the work to nobody. Latest run of each step, in the order they were created.
pub fn final_steps(workflow: &WorkflowDefinition, steps: &[WorkflowStepState]) -> Vec<i32> {
    let mut latest: BTreeMap<&str, i32> = BTreeMap::new();
    for step in steps {
        if step.status == WorkflowStepStatus::Succeeded
            && delivered_edges(workflow, step).is_empty()
        {
            let entry = latest.entry(step.node_id.as_str()).or_insert(step.index);
            *entry = (*entry).max(step.index);
        }
    }
    let mut indexes: Vec<i32> = latest.into_values().collect();
    indexes.sort_unstable();
    indexes
}

/// What a step that hands on data is told (#610): the object goes with the outcome
/// through the tool, and the answer's line cannot carry it.
pub fn data_directive(schema: &serde_json::Value) -> String {
    format!(
        "This step hands data to the steps after it. Report it with your outcome by calling the ORBIT tool `report_outcome` with `outcome` and `data`; the OUTCOME line cannot carry it, and without the data this step counts as failed. `data` is a JSON object of this shape:\n\n{schema}"
    )
}

/// The instruction a step with outcomes gets, so the agent knows how to report one.
pub fn outcome_directive(outcomes: &[String]) -> Option<String> {
    if outcomes.is_empty() {
        return None;
    }
    Some(format!(
        "When you are done, end your final answer with one line of exactly this form, choosing one value:\n\nOUTCOME: <{}>\n\nThe platform reads that line to decide which step runs next. Without it this step counts as failed.",
        outcomes.join(" | ")
    ))
}

const OUTCOME_DECORATION: &[char] = &['*', '_', '`', '#', '>', ' ', '\t', '-'];

/// The text after `OUTCOME:` on `line`, however the agent decorated the line; `None`
/// when the line is not an outcome line.
fn outcome_text(line: &str) -> Option<&str> {
    let line = line.trim().trim_start_matches(OUTCOME_DECORATION);
    let head = line.get(..8)?;
    head.eq_ignore_ascii_case("outcome:").then(|| &line[8..])
}

/// The declared outcome `text` names: the whole text (`pass`, `**pass**`, `<pass>.`) or,
/// failing that, its first word (`pass (2 warnings)`). `None` for prose such as
/// `see the details above`.
fn declared_outcome<'a>(text: &str, declared: &'a [String]) -> Option<&'a String> {
    let clean = |value: &str| {
        value
            .trim_matches(|c: char| {
                OUTCOME_DECORATION.contains(&c)
                    || matches!(
                        c,
                        '<' | '>' | '.' | ',' | ';' | ':' | '!' | '"' | '\'' | '(' | ')'
                    )
            })
            .to_ascii_lowercase()
    };
    let whole = clean(text);
    let first = text
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ',' | ';'))
        .map(clean)
        .find(|word| !word.is_empty())
        .unwrap_or_default();
    declared
        .iter()
        .find(|outcome| **outcome == whole)
        .or_else(|| declared.iter().find(|outcome| **outcome == first))
        // A name may itself end in `-` or `_`, which cleaning takes off the answer.
        .or_else(|| declared.iter().find(|outcome| clean(outcome) == whole))
}

/// The answer without the `OUTCOME:` line `parse_outcome` read `outcome` from: what the
/// next step receives. The line is for the platform; handed on, it would read as an
/// instruction to the next agent, which then tends to repeat it. Other lines that happen
/// to start with "Outcome:" stay.
pub fn without_outcome_line(text: &str, outcome: &str) -> String {
    without_line_naming(text, std::slice::from_ref(&outcome.to_string()))
}

/// The answer without its last `OUTCOME:` line that names any of `labels`. For a step
/// whose outcome was reported through the broker (#610): its answer may still end with
/// a line, and that line may name another label than the one that routed the step.
/// Handed on, it would contradict what happened.
pub fn without_line_naming(text: &str, labels: &[String]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let is_line = |line: &&str| {
        outcome_text(line).is_some_and(|rest| declared_outcome(rest, labels).is_some())
    };
    match lines.iter().rposition(is_line) {
        Some(at) => {
            let mut kept: Vec<&str> = lines[..at].to_vec();
            kept.extend(lines[at + 1..].iter().copied());
            kept.join("\n").trim_end().to_string()
        }
        None => text.to_string(),
    }
}

/// Read the outcome a step reported: the last `OUTCOME: <label>` line of its answer whose
/// label is one of `declared`. Lines that start with "Outcome:" but name no declared
/// outcome (prose) are skipped. `None` when no line names one.
pub fn parse_outcome(text: &str, declared: &[String]) -> Option<String> {
    text.lines()
        .rev()
        .filter_map(outcome_text)
        .find_map(|rest| declared_outcome(rest, declared))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str) -> WorkflowNode {
        WorkflowNode {
            id: id.into(),
            name: id.to_uppercase(),
            agent_id: Uuid::nil(),
            instructions: String::new(),
            outcomes: Vec::new(),
            output_schema: None,
            artifacts: Vec::new(),
            max_runs: None,
            model: None,
            position: None,
        }
    }

    fn edge(from: &str, to: &str, when: WorkflowWhen, outcome: Option<&str>) -> WorkflowEdge {
        WorkflowEdge {
            id: format!("{from}>{to}:{when:?}:{}", outcome.unwrap_or("")),
            from: from.into(),
            to: to.into(),
            when,
            outcome: outcome.map(str::to_string),
        }
    }

    fn ok(from: &str, to: &str) -> WorkflowEdge {
        edge(from, to, WorkflowWhen::Success, None)
    }

    /// Drives a run in memory: `results` says how each started step ends.
    struct Sim<'a> {
        workflow: &'a WorkflowDefinition,
        steps: Vec<WorkflowStepState>,
        log: Vec<String>,
    }

    impl<'a> Sim<'a> {
        fn new(workflow: &'a WorkflowDefinition) -> Self {
            assert_eq!(workflow.validate(), Vec::new());
            Self {
                workflow,
                steps: Vec::new(),
                log: Vec::new(),
            }
        }

        /// Plan once and create the steps it starts. Returns the verdict.
        fn tick(&mut self) -> WorkflowVerdict {
            let plan = plan(self.workflow, &self.steps);
            let mut started: Vec<String> = Vec::new();
            for activation in plan.start {
                started.push(activation.node_id.clone());
                self.steps.push(WorkflowStepState {
                    index: self.steps.len() as i32,
                    node_id: activation.node_id,
                    status: WorkflowStepStatus::Running,
                    outcome: None,
                    activated_by: activation.tokens,
                });
            }
            if !started.is_empty() {
                self.log.push(started.join("+"));
            }
            plan.verdict
        }

        fn finish(&mut self, node: &str, status: WorkflowStepStatus, outcome: Option<&str>) {
            let step = self
                .steps
                .iter_mut()
                .find(|step| step.node_id == node && step.status == WorkflowStepStatus::Running)
                .unwrap_or_else(|| panic!("{node} is not running"));
            step.status = status;
            step.outcome = outcome.map(str::to_string);
        }

        fn succeed(&mut self, node: &str) {
            self.finish(node, WorkflowStepStatus::Succeeded, None);
        }
    }

    #[test]
    fn a_line_of_steps_runs_in_order() {
        let workflow = WorkflowDefinition {
            nodes: vec![node("a"), node("b"), node("c")],
            edges: vec![ok("start", "a"), ok("a", "b"), ok("b", "c")],
        };
        let mut sim = Sim::new(&workflow);
        assert_eq!(sim.tick(), WorkflowVerdict::Running);
        sim.succeed("a");
        sim.tick();
        sim.succeed("b");
        sim.tick();
        // Planning again while c runs starts nothing new.
        assert_eq!(sim.tick(), WorkflowVerdict::Running);
        sim.succeed("c");
        assert_eq!(sim.tick(), WorkflowVerdict::Succeeded);
        assert_eq!(sim.log, ["a", "b", "c"]);
        assert_eq!(final_steps(&workflow, &sim.steps), [2]);
    }

    #[test]
    fn parallel_branches_run_together_and_the_join_waits_for_both() {
        let workflow = WorkflowDefinition {
            nodes: vec![node("plan"), node("web"), node("api"), node("review")],
            edges: vec![
                ok("start", "plan"),
                ok("plan", "web"),
                ok("plan", "api"),
                ok("web", "review"),
                ok("api", "review"),
            ],
        };
        let mut sim = Sim::new(&workflow);
        sim.tick();
        sim.succeed("plan");
        sim.tick();
        sim.succeed("web");
        // api is still busy and can deliver to review, so review waits.
        assert_eq!(sim.tick(), WorkflowVerdict::Running);
        assert_eq!(sim.log, ["plan", "api+web"]);
        sim.succeed("api");
        sim.tick();
        assert_eq!(sim.log, ["plan", "api+web", "review"]);
        let review = sim.steps.last().unwrap();
        assert_eq!(review.activated_by.len(), 2);
        sim.succeed("review");
        assert_eq!(sim.tick(), WorkflowVerdict::Succeeded);
    }

    #[test]
    fn an_outcome_chooses_the_branch_and_the_join_does_not_wait_for_the_other() {
        let mut triage = node("triage");
        triage.outcomes = vec!["bug".into(), "feature".into()];
        let workflow = WorkflowDefinition {
            nodes: vec![triage, node("fix"), node("build"), node("report")],
            edges: vec![
                ok("start", "triage"),
                edge("triage", "fix", WorkflowWhen::Outcome, Some("bug")),
                edge("triage", "build", WorkflowWhen::Outcome, Some("feature")),
                ok("fix", "report"),
                ok("build", "report"),
            ],
        };
        let mut sim = Sim::new(&workflow);
        sim.tick();
        sim.finish("triage", WorkflowStepStatus::Succeeded, Some("bug"));
        sim.tick();
        sim.succeed("fix");
        sim.tick();
        sim.succeed("report");
        assert_eq!(sim.tick(), WorkflowVerdict::Succeeded);
        assert_eq!(sim.log, ["triage", "fix", "report"]);
    }

    fn test_fix_loop(max_runs: Option<u32>) -> WorkflowDefinition {
        let mut test = node("test");
        test.outcomes = vec!["pass".into(), "fail".into()];
        test.max_runs = max_runs;
        WorkflowDefinition {
            nodes: vec![node("build"), test, node("fix"), node("deploy")],
            edges: vec![
                ok("start", "build"),
                ok("build", "test"),
                edge("test", "deploy", WorkflowWhen::Outcome, Some("pass")),
                edge("test", "fix", WorkflowWhen::Outcome, Some("fail")),
                ok("fix", "test"),
            ],
        }
    }

    #[test]
    fn a_loop_repeats_until_the_outcome_changes() {
        let workflow = test_fix_loop(None);
        let mut sim = Sim::new(&workflow);
        sim.tick();
        sim.succeed("build");
        sim.tick();
        sim.finish("test", WorkflowStepStatus::Succeeded, Some("fail"));
        sim.tick();
        sim.succeed("fix");
        sim.tick();
        sim.finish("test", WorkflowStepStatus::Succeeded, Some("pass"));
        sim.tick();
        sim.succeed("deploy");
        assert_eq!(sim.tick(), WorkflowVerdict::Succeeded);
        assert_eq!(sim.log, ["build", "test", "fix", "test", "deploy"]);
        assert_eq!(final_steps(&workflow, &sim.steps), [4]);
    }

    #[test]
    fn a_loop_stops_at_the_step_limit() {
        let workflow = test_fix_loop(Some(2));
        let mut sim = Sim::new(&workflow);
        sim.tick();
        sim.succeed("build");
        for _ in 0..2 {
            sim.tick();
            sim.finish("test", WorkflowStepStatus::Succeeded, Some("fail"));
            sim.tick();
            sim.succeed("fix");
        }
        assert_eq!(
            sim.tick(),
            WorkflowVerdict::Failed(WorkflowFailure {
                message: "step 'TEST' was due to run again but reached its limit of 2 runs".into(),
                step: None,
            })
        );
    }

    #[test]
    fn an_unhandled_failure_fails_the_run_and_a_handled_one_does_not() {
        let unhandled = WorkflowDefinition {
            nodes: vec![node("a"), node("b")],
            edges: vec![ok("start", "a"), ok("a", "b")],
        };
        let mut sim = Sim::new(&unhandled);
        sim.tick();
        sim.finish("a", WorkflowStepStatus::Failed, None);
        assert_eq!(
            sim.tick(),
            WorkflowVerdict::Failed(WorkflowFailure {
                message: "step 'A' failed".into(),
                step: Some(0),
            })
        );

        let handled = WorkflowDefinition {
            nodes: vec![node("a"), node("b"), node("cleanup")],
            edges: vec![
                ok("start", "a"),
                ok("a", "b"),
                edge("a", "cleanup", WorkflowWhen::Failure, None),
            ],
        };
        let mut sim = Sim::new(&handled);
        sim.tick();
        sim.finish("a", WorkflowStepStatus::Failed, None);
        sim.tick();
        sim.succeed("cleanup");
        assert_eq!(sim.tick(), WorkflowVerdict::Succeeded);
        assert_eq!(sim.log, ["a", "cleanup"]);
    }

    #[test]
    fn a_step_that_starts_the_run_and_closes_a_loop_does_not_wait_for_itself() {
        // start -> a -> b -> a (always). a must start although b can reach it.
        let mut a = node("a");
        a.max_runs = Some(2);
        let workflow = WorkflowDefinition {
            nodes: vec![a, node("b")],
            edges: vec![ok("start", "a"), ok("a", "b"), ok("b", "a")],
        };
        let mut sim = Sim::new(&workflow);
        sim.tick();
        sim.succeed("a");
        sim.tick();
        sim.succeed("b");
        sim.tick();
        sim.succeed("a");
        sim.tick();
        sim.succeed("b");
        assert!(matches!(sim.tick(), WorkflowVerdict::Failed(_)));
        assert_eq!(sim.log, ["a", "b", "a", "b"]);
    }

    #[test]
    fn two_starting_steps_on_one_loop_do_not_deadlock() {
        let workflow = WorkflowDefinition {
            nodes: vec![node("a"), node("b")],
            edges: vec![
                ok("start", "a"),
                ok("start", "b"),
                edge("a", "b", WorkflowWhen::Failure, None),
                edge("b", "a", WorkflowWhen::Failure, None),
            ],
        };
        let mut sim = Sim::new(&workflow);
        sim.tick();
        assert_eq!(sim.log, ["a+b"]);
        sim.succeed("a");
        sim.succeed("b");
        assert_eq!(sim.tick(), WorkflowVerdict::Succeeded);
    }

    #[test]
    fn planning_is_repeatable() {
        let workflow = test_fix_loop(None);
        let first = plan(&workflow, &[]);
        assert_eq!(first, plan(&workflow, &[]));
        assert_eq!(first.start.len(), 1);
        assert_eq!(first.start[0].attempt, 1);
    }

    #[test]
    fn validation_reports_what_is_wrong() {
        let messages = |workflow: &WorkflowDefinition| -> Vec<String> {
            workflow
                .validate()
                .into_iter()
                .map(|issue| issue.message)
                .collect()
        };
        assert!(messages(&WorkflowDefinition::default())[0].contains("at least one step"));

        let no_start = WorkflowDefinition {
            nodes: vec![node("a")],
            edges: vec![],
        };
        assert!(messages(&no_start)[0].contains("starting step"));

        let orphan = WorkflowDefinition {
            nodes: vec![node("a"), node("b")],
            edges: vec![ok("start", "a")],
        };
        assert!(messages(&orphan)[0].contains("can never run"));

        let bad_outcome = WorkflowDefinition {
            nodes: vec![node("a"), node("b")],
            edges: vec![
                ok("start", "a"),
                edge("a", "b", WorkflowWhen::Outcome, Some("pass")),
            ],
        };
        assert!(messages(&bad_outcome)[0].contains("no outcome 'pass'"));

        let mut reserved = node("start");
        reserved.name = "Start".into();
        let reserved = WorkflowDefinition {
            nodes: vec![reserved],
            edges: vec![],
        };
        assert!(messages(&reserved)[0].contains("reserved"));

        let unknown = WorkflowDefinition {
            nodes: vec![node("a")],
            edges: vec![ok("start", "a"), ok("a", "ghost")],
        };
        assert!(messages(&unknown)[0].contains("unknown step 'ghost'"));
    }

    /// The cases the web editor's `workflowIssues` is tested against too
    /// (`apps/web/lib/workflow.test.ts`), so the two checks cannot drift apart.
    #[test]
    fn shared_validation_fixture() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/workflow-validation.json"))
                .expect("fixture is JSON");
        let cases = fixture["cases"].as_array().expect("cases");
        assert!(cases.len() > 20);
        for case in cases {
            let name = case["name"].as_str().expect("name");
            let workflow: WorkflowDefinition =
                serde_json::from_value(case["workflow"].clone()).expect(name);
            let issues = workflow.validate();
            if case["valid"].as_bool().expect("valid") {
                assert!(issues.is_empty(), "{name}: {issues:?}");
            } else {
                let path = case["path"].as_str().expect("invalid cases name a path");
                assert!(
                    issues.iter().any(|issue| issue.path == path),
                    "{name}: expected an issue at {path}, got {issues:?}"
                );
            }
        }
    }

    #[test]
    fn agents_are_listed_once() {
        let mut second = node("b");
        second.agent_id = Uuid::from_u128(7);
        let workflow = WorkflowDefinition {
            nodes: vec![node("a"), second, node("c")],
            edges: vec![],
        };
        assert_eq!(workflow.agent_ids(), [Uuid::nil(), Uuid::from_u128(7)]);
    }

    #[test]
    fn a_line_naming_any_listed_label_is_removed_and_prose_stays() {
        let labels = vec!["pass".to_string(), "fail".to_string()];
        assert_eq!(
            without_line_naming("all green\n\nOUTCOME: pass", &labels),
            "all green"
        );
        assert_eq!(
            without_line_naming("Outcome: see above\nred\n**OUTCOME: fail**\n", &labels),
            "Outcome: see above\nred"
        );
        // Only the last such line goes, as only the last one is read.
        assert_eq!(
            without_line_naming("OUTCOME: fail\nretried\nOUTCOME: pass", &labels),
            "OUTCOME: fail\nretried"
        );
        assert_eq!(without_line_naming("no line", &labels), "no line");
        assert_eq!(
            without_line_naming("OUTCOME: maybe", &labels),
            "OUTCOME: maybe"
        );
        assert_eq!(
            without_outcome_line("OUTCOME: pass", "fail"),
            "OUTCOME: pass",
            "the single-label form is unchanged"
        );
    }

    #[test]
    fn a_step_that_hands_on_data_declares_a_schema_of_the_subset_and_an_outcome() {
        let mut workflow = WorkflowDefinition {
            nodes: vec![node("review"), node("fix")],
            edges: vec![ok("start", "review"), ok("review", "fix")],
        };
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "verdict": { "type": "string", "enum": ["accept", "revise"] } },
            "required": ["verdict"]
        });
        workflow.nodes[0].output_schema = Some(schema.clone());
        let issues = workflow.validate();
        assert!(
            issues
                .iter()
                .any(|issue| issue.path.ends_with("outputSchema")
                    && issue.message.contains("needs at least one outcome")),
            "{issues:?}"
        );
        workflow.nodes[0].outcomes = vec!["done".into()];
        assert_eq!(workflow.validate(), Vec::new());
        let text = serde_json::to_value(&workflow).unwrap();
        assert_eq!(text["nodes"][0]["outputSchema"], schema);
        assert!(text["nodes"][1].get("outputSchema").is_none());

        workflow.nodes[0].output_schema = Some(serde_json::json!({
            "type": "object",
            "properties": { "verdict": { "type": "string", "pattern": "^(a+)+$" } }
        }));
        let issues = workflow.validate();
        assert!(
            issues
                .iter()
                .any(|issue| issue.path.ends_with("outputSchema")
                    && issue.message.contains("`pattern` is not supported")),
            "{issues:?}"
        );
        assert!(data_directive(&schema).contains("\"verdict\""));
    }

    #[test]
    fn a_parked_step_holds_the_run_and_a_replaced_one_runs_again_within_its_limit() {
        let mut test = node("test");
        test.outcomes = vec!["pass".into(), "fail".into()];
        test.max_runs = Some(2);
        let workflow = WorkflowDefinition {
            nodes: vec![node("plan"), test, node("docs"), node("ship")],
            edges: vec![
                ok("start", "plan"),
                ok("plan", "test"),
                ok("plan", "docs"),
                edge("test", "ship", WorkflowWhen::Outcome, Some("pass")),
                ok("docs", "ship"),
            ],
        };
        assert_eq!(workflow.validate(), Vec::new());
        assert!(parks_without_outcome(&workflow, "test"));
        let state = |index: i32, node: &str, status: &str, from: Vec<(&str, Option<i32>)>| {
            WorkflowStepState {
                index,
                node_id: node.into(),
                status: WorkflowStepStatus::parse(status),
                outcome: None,
                activated_by: from
                    .into_iter()
                    .map(|(from, step)| WorkflowToken {
                        edge: workflow
                            .edges
                            .iter()
                            .find(|edge| edge.from == from && Some(index) != step)
                            .map(|edge| edge.id.clone())
                            .unwrap(),
                        step,
                    })
                    .collect(),
            }
        };
        let token = |from: &str, to: &str, step: Option<i32>| WorkflowToken {
            edge: workflow
                .edges
                .iter()
                .find(|edge| edge.from == from && edge.to == to)
                .unwrap()
                .id
                .clone(),
            step,
        };
        let step = |index: i32, node: &str, status: &str, tokens: Vec<WorkflowToken>| {
            let mut made = state(index, node, status, Vec::new());
            made.activated_by = tokens;
            made
        };
        let plan_step = step(0, "plan", "succeeded", vec![token("start", "plan", None)]);
        let docs = step(2, "docs", "succeeded", vec![token("plan", "docs", Some(0))]);
        let parked = step(
            1,
            "test",
            STEP_NEEDS_ATTENTION,
            vec![token("plan", "test", Some(0))],
        );

        // Parked: the run waits, the join does not start, nothing fails.
        let waiting = plan(
            &workflow,
            &[plan_step.clone(), parked.clone(), docs.clone()],
        );
        assert_eq!(waiting.verdict, WorkflowVerdict::Running);
        assert!(waiting.start.is_empty(), "{:?}", waiting.start);

        // A person chose the outcome: the step is an ordinary succeeded step.
        let mut chosen = parked.clone();
        chosen.status = WorkflowStepStatus::Succeeded;
        chosen.outcome = Some("pass".into());
        let goes_on = plan(&workflow, &[plan_step.clone(), chosen, docs.clone()]);
        assert_eq!(
            goes_on
                .start
                .iter()
                .map(|start| start.node_id.as_str())
                .collect::<Vec<_>>(),
            ["ship"]
        );

        // A person had it run again: the same delivery starts the step once more, as
        // its second run, and the replaced row neither fails the run nor delivers.
        let mut replaced = parked.clone();
        replaced.status = WorkflowStepStatus::parse(STEP_RETRIED);
        let again = plan(
            &workflow,
            &[plan_step.clone(), replaced.clone(), docs.clone()],
        );
        assert_eq!(again.verdict, WorkflowVerdict::Running);
        assert_eq!(again.start.len(), 1);
        assert_eq!(again.start[0].node_id, "test");
        assert_eq!(again.start[0].attempt, 2);
        assert_eq!(again.start[0].tokens, parked.activated_by);
        // While the second run works, the plan is stable.
        let second = step(3, "test", "running", parked.activated_by.clone());
        let stable = plan(
            &workflow,
            &[
                plan_step.clone(),
                replaced.clone(),
                docs.clone(),
                second.clone(),
            ],
        );
        assert!(stable.start.is_empty());
        assert_eq!(stable.verdict, WorkflowVerdict::Running);
        // The replaced run counts against the step's limit: a third run is refused.
        let mut second_replaced = second;
        second_replaced.status = WorkflowStepStatus::Replaced;
        let over = plan(&workflow, &[plan_step, replaced, docs, second_replaced]);
        assert!(
            matches!(&over.verdict, WorkflowVerdict::Failed(failure) if failure.message.contains("limit of 2 runs")),
            "{:?}",
            over.verdict
        );

        // A step whose failure a line handles is not parked: that line keeps working.
        let mut handled = workflow.clone();
        handled
            .edges
            .push(edge("test", "docs", WorkflowWhen::Failure, None));
        assert!(!parks_without_outcome(&handled, "test"));
        let mut always = workflow.clone();
        always
            .edges
            .push(edge("test", "docs", WorkflowWhen::Always, None));
        assert!(!parks_without_outcome(&always, "test"));
        // A status this build does not know still reads as failed.
        assert_eq!(
            WorkflowStepStatus::parse("mystery"),
            WorkflowStepStatus::Failed
        );
    }

    #[test]
    fn outcomes_are_read_from_the_last_marker_line() {
        let declared = vec!["pass".to_string(), "fail".to_string()];
        assert_eq!(
            parse_outcome("All green.\n\nOUTCOME: pass", &declared).as_deref(),
            Some("pass")
        );
        assert_eq!(
            parse_outcome("OUTCOME: pass\nlater\n**Outcome: FAIL**\n", &declared).as_deref(),
            Some("fail")
        );
        assert_eq!(
            parse_outcome("- outcome: `pass`.", &declared).as_deref(),
            Some("pass")
        );
        assert_eq!(parse_outcome("OUTCOME: maybe", &declared), None);
        let dashed = vec!["retry-".to_string(), "pass".to_string()];
        assert_eq!(
            parse_outcome("OUTCOME: retry-", &dashed).as_deref(),
            Some("retry-")
        );
        // Prose that starts with "Outcome:" does not hide the directive above it (#435).
        assert_eq!(
            parse_outcome("OUTCOME: pass\nOutcome: see the details above", &declared).as_deref(),
            Some("pass")
        );
        assert_eq!(
            parse_outcome("OUTCOME: pass (2 warnings)", &declared).as_deref(),
            Some("pass")
        );
        assert_eq!(
            parse_outcome("OUTCOME: fail\nOUTCOME: maybe later", &declared).as_deref(),
            Some("fail")
        );
        assert_eq!(
            without_outcome_line("All green.\n\n**OUTCOME: pass**\n", "pass"),
            "All green."
        );
        assert_eq!(
            without_outcome_line("OUTCOME: fail\nfirst\nOutcome: pass\nafter", "pass"),
            "OUTCOME: fail\nfirst\nafter"
        );
        // Only the line that was parsed goes; the prose line after it stays.
        assert_eq!(
            without_outcome_line("Done.\nOUTCOME: pass\nOutcome: see above", "pass"),
            "Done.\nOutcome: see above"
        );
        assert_eq!(
            without_outcome_line("No line here.", "pass"),
            "No line here."
        );
        assert_eq!(parse_outcome("The outcome: pass", &declared), None);
        assert_eq!(parse_outcome("", &declared), None);
        assert!(outcome_directive(&declared)
            .unwrap()
            .contains("pass | fail"));
        assert_eq!(outcome_directive(&[]), None);
    }
}
