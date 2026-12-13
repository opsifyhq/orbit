//! Measures of a delegated task (#670): what was accepted, how much attention it took,
//! how often it was redone and what it cost.
//!
//! Pure functions over plain facts. The store collects the facts, the API serves the
//! result, and `docs/architecture/task-measures.md` is the dictionary of every field.
//!
//! Three rules run through the module:
//!
//! - **Unknown is not zero.** A value that was not observed is `None`. A cost that
//!   covers only part of the executions says so.
//! - **A window is closed.** Nothing at or after `until` is counted, so the measures
//!   of a past window do not change when they are computed again.
//! - **Merged is not accepted.** Acceptance is a person's recorded verdict. A merge
//!   is what the code host reports. Both are kept and neither stands in for the other.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Where a task stands. Exactly one per task, derived by [`disposition`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    /// A reviewer recorded that the change is accepted.
    AcceptedByHuman,
    /// The code host reports the change request as merged and no reviewer recorded a
    /// verdict. Not an acceptance.
    Merged,
    /// A reviewer declined the change, or the code host reports the change request
    /// as closed without a merge and no reviewer recorded a verdict.
    Declined,
    /// A reviewer recorded that the task was given up.
    Abandoned,
    /// A change request is open, or work was done and nobody has decided.
    Unresolved,
    /// Nothing was recorded and the code host was not read.
    Unknown,
}

impl Disposition {
    pub const ALL: [Disposition; 6] = [
        Self::AcceptedByHuman,
        Self::Merged,
        Self::Declined,
        Self::Abandoned,
        Self::Unresolved,
        Self::Unknown,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AcceptedByHuman => "accepted_by_human",
            Self::Merged => "merged",
            Self::Declined => "declined",
            Self::Abandoned => "abandoned",
            Self::Unresolved => "unresolved",
            Self::Unknown => "unknown",
        }
    }
}

/// What a reviewer recorded about a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Accepted,
    Declined,
    Abandoned,
}

impl Verdict {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "accepted" => Some(Self::Accepted),
            "declined" => Some(Self::Declined),
            "abandoned" => Some(Self::Abandoned),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::Abandoned => "abandoned",
        }
    }
}

/// What the code host said about the change request when it was last read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RemoteState {
    Open,
    Merged,
    Closed,
}

impl RemoteState {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "open" => Some(Self::Open),
            "merged" => Some(Self::Merged),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }
}

/// How a price is to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CostBasis {
    /// Charged per token by the provider, at the operator's stated price.
    Metered,
    /// The operator's own estimate, for example of internal compute.
    Estimated,
    /// Paid for as a subscription: no charge per token, and not zero either.
    Subscription,
}

impl CostBasis {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "metered" => Some(Self::Metered),
            "estimated" => Some(Self::Estimated),
            "subscription" => Some(Self::Subscription),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Metered => "metered",
            Self::Estimated => "estimated",
            Self::Subscription => "subscription",
        }
    }
}

/// One line of an operator's price list. Amounts are millionths of the currency unit
/// per million tokens, so every sum is an integer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Price {
    /// `provider/model`, as the agent version names it.
    pub model: String,
    pub basis: CostBasis,
    pub currency: String,
    /// The operator's name for the price list this line belongs to.
    pub version: String,
    pub input_micros_per_million: i64,
    pub output_micros_per_million: i64,
    pub effective_from: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub struct ExecutionFacts {
    pub created_at: DateTime<Utc>,
    pub failed: bool,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    /// `provider/model` when the platform chose the model. `None` when the harness
    /// did: the platform does not know what ran.
    pub model: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ApprovalFacts {
    pub requested_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    /// Decided by a person, not by expiry.
    pub by_person: bool,
    pub rejected: bool,
}

/// One start of the task: a team run.
#[derive(Debug, Clone, Default)]
pub struct AttemptFacts {
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Started by a person. The first start of an item a person queued by hand is
    /// one as well; only later ones count as an intervention.
    pub by_person: bool,
    /// The attempt left a change request on the code host.
    pub produced_change: bool,
    /// The delivery result says the goal was reached (`completed`, or `unverified`
    /// where the code host's adapter is capped).
    pub delivered: bool,
    pub executions: Vec<ExecutionFacts>,
    pub approvals: Vec<ApprovalFacts>,
}

#[derive(Debug, Clone, Default)]
pub struct TaskFacts {
    /// The ownership key of the issue (#694, #700) when the code host gave a stable
    /// repository id. Otherwise a key of the queue item, which does not survive a
    /// rename or a second team.
    pub key: String,
    pub stable_key: bool,
    pub code_host: Option<String>,
    pub instance: Option<String>,
    /// The change request: code host, instance and the code host's own id of it.
    /// Never a path or a number alone. Two tasks may share one.
    pub change: Option<String>,
    /// Some attempts of this task belong to teams the caller may not see.
    pub partial: bool,
    pub attempts: Vec<AttemptFacts>,
    pub verdicts: Vec<(Verdict, DateTime<Utc>)>,
    pub remote: Vec<(RemoteState, DateTime<Utc>)>,
    /// When a person stepped in other than by starting an attempt: a cancellation, a
    /// retry or requeue, a repair of the issue's labels and comment, a recovery
    /// resolution.
    pub actions: Vec<DateTime<Utc>>,
}

/// A sum of money in millionths of a currency unit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Money {
    pub metered_micros: i64,
    pub estimated_micros: i64,
}

impl Money {
    pub fn total(self) -> i64 {
        self.metered_micros + self.estimated_micros
    }
}

/// What the model usage of a task cost, as far as it is known.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Cost {
    /// Per currency. Empty when nothing could be priced: that is unknown, not free.
    pub by_currency: BTreeMap<String, Money>,
    /// Executions with a metered or estimated price and a token count.
    pub priced_executions: u32,
    /// Executions under a subscription price: paid for, without a charge per token.
    pub subscription_executions: u32,
    /// Executions with no price, no known model or no token count.
    pub unknown_executions: u32,
    /// The price lists that were applied.
    pub pricing_versions: BTreeSet<String>,
}

impl Cost {
    /// Every execution has a metered or estimated price. When false, the amounts are
    /// a lower bound.
    pub fn complete(&self) -> bool {
        self.subscription_executions == 0 && self.unknown_executions == 0
    }

    fn add(&mut self, other: &Cost) {
        for (currency, money) in &other.by_currency {
            let sum = self.by_currency.entry(currency.clone()).or_default();
            sum.metered_micros += money.metered_micros;
            sum.estimated_micros += money.estimated_micros;
        }
        self.priced_executions += other.priced_executions;
        self.subscription_executions += other.subscription_executions;
        self.unknown_executions += other.unknown_executions;
        self.pricing_versions
            .extend(other.pricing_versions.iter().cloned());
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskMeasure {
    pub key: String,
    pub stable_key: bool,
    pub code_host: Option<String>,
    pub instance: Option<String>,
    pub change: Option<String>,
    pub partial: bool,
    pub disposition: Disposition,
    /// The code host's last word was `merged`, whatever a reviewer recorded.
    pub merged: bool,
    pub started_at: DateTime<Utc>,

    pub attempts: u32,
    /// Attempts after the first.
    pub retries: u32,
    pub executions: u32,
    pub failed_executions: u32,

    /// From the first start to the end of the first attempt that left a change
    /// request. `None`: no attempt has.
    pub first_result_seconds: Option<i64>,
    /// From the first start to the end of the first attempt whose goal was reached.
    pub delivery_seconds: Option<i64>,
    /// From the first start to the verdict or code-host state that settled the task.
    pub resolution_seconds: Option<i64>,
    /// Time during which at least one approval was waiting for a decision. Waiting,
    /// not work: nobody is known to have been busy.
    pub wait_seconds: i64,
    /// Time a person spent on the task. Not observed by the platform, so always
    /// `None`; it is never derived from waiting.
    pub active_human_seconds: Option<i64>,

    pub decisions_requested: u32,
    /// Decided by a person.
    pub decisions_made: u32,
    pub decisions_rejected: u32,
    /// Still waiting at the end of the window.
    pub decisions_pending: u32,
    /// Attempts after the first that a person started, and a person's other actions
    /// on the task: cancellations, retries, requeues, issue repairs and recovery
    /// resolutions.
    pub interventions: u32,
    /// Attempts started after a rejection or a declined verdict, plus reopenings.
    pub rework: u32,
    /// The code host reported the change request open again after merged or closed.
    pub reopened: u32,
    /// Commits a person added to the change. Not read from the code host: `None`.
    pub corrective_edits: Option<u32>,

    pub input_tokens: i64,
    pub output_tokens: i64,
    /// Executions that reported a token count. The token sums cover only these.
    pub executions_with_usage: u32,
    pub cost: Cost,
}

/// Why a ratio has no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoValue {
    /// No change was accepted in the window: there is nothing to divide by.
    NoAcceptedChange,
    /// Nothing could be priced.
    NoKnownCost,
}

#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CostPerAcceptedChange {
    /// Per currency: the cost of every task in the window, failed and declined ones
    /// included, divided by the accepted changes.
    pub by_currency: BTreeMap<String, i64>,
    pub no_value: Option<NoValue>,
    /// Some executions have no metered or estimated price: the amounts are at least
    /// this much.
    pub lower_bound: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Aggregate {
    pub tasks: u32,
    /// Tasks per disposition. Every disposition is present, with zero where none.
    pub by_disposition: BTreeMap<String, u32>,
    /// Distinct changes of tasks a reviewer accepted. Two tasks that share one
    /// change request count once.
    pub accepted_changes: u32,
    /// Distinct changes the code host reports as merged, accepted or not.
    pub merged_changes: u32,
    pub attempts: u32,
    pub retries: u32,
    pub executions: u32,
    pub failed_executions: u32,
    pub decisions_requested: u32,
    pub decisions_made: u32,
    pub decisions_rejected: u32,
    pub interventions: u32,
    pub rework: u32,
    pub reopened: u32,
    pub wait_seconds: i64,
    /// The median of decisions a person made per accepted task. `None` without one.
    pub median_decisions_per_accepted_task: Option<f64>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub executions_with_usage: u32,
    pub cost: Cost,
    pub cost_per_accepted_change: CostPerAcceptedChange,
    /// Tasks with attempts the caller may not see. Their measures cover the visible
    /// part only.
    pub partial_tasks: u32,
    /// Tasks without a stable key: the same issue reached another way would count
    /// as another task.
    pub unstable_keys: u32,
}

/// The price for an execution: the line for its model with the latest
/// `effective_from` at or before the execution's creation.
fn price_for<'a>(prices: &'a [Price], model: &str, at: DateTime<Utc>) -> Option<&'a Price> {
    prices
        .iter()
        .filter(|price| price.model == model && price.effective_from <= at)
        .max_by(|a, b| (a.effective_from, &a.version).cmp(&(b.effective_from, &b.version)))
}

fn cost_of(execution: &ExecutionFacts, prices: &[Price]) -> Cost {
    let mut cost = Cost::default();
    let price = execution
        .model
        .as_deref()
        .and_then(|model| price_for(prices, model, execution.created_at));
    let Some(price) = price else {
        cost.unknown_executions = 1;
        return cost;
    };
    if price.basis == CostBasis::Subscription {
        cost.subscription_executions = 1;
        cost.pricing_versions.insert(price.version.clone());
        return cost;
    }
    if execution.input_tokens.is_none() && execution.output_tokens.is_none() {
        cost.unknown_executions = 1;
        return cost;
    }
    let micros = (i128::from(execution.input_tokens.unwrap_or(0))
        * i128::from(price.input_micros_per_million)
        + i128::from(execution.output_tokens.unwrap_or(0))
            * i128::from(price.output_micros_per_million)
        + 500_000)
        / 1_000_000;
    let micros = i64::try_from(micros).unwrap_or(i64::MAX);
    let money = cost.by_currency.entry(price.currency.clone()).or_default();
    match price.basis {
        CostBasis::Metered => money.metered_micros = micros,
        _ => money.estimated_micros = micros,
    }
    cost.priced_executions = 1;
    cost.pricing_versions.insert(price.version.clone());
    cost
}

/// The disposition from the latest verdict and the latest code-host state. A
/// reviewer's verdict decides; without one the code host's state is reported as what
/// it is.
pub fn disposition(
    verdict: Option<Verdict>,
    remote: Option<RemoteState>,
    worked: bool,
) -> Disposition {
    match (verdict, remote) {
        (Some(Verdict::Accepted), _) => Disposition::AcceptedByHuman,
        (Some(Verdict::Declined), _) => Disposition::Declined,
        (Some(Verdict::Abandoned), _) => Disposition::Abandoned,
        (None, Some(RemoteState::Merged)) => Disposition::Merged,
        (None, Some(RemoteState::Closed)) => Disposition::Declined,
        (None, Some(RemoteState::Open)) => Disposition::Unresolved,
        (None, None) if worked => Disposition::Unresolved,
        (None, None) => Disposition::Unknown,
    }
}

/// Seconds covered by at least one of the intervals.
fn covered(mut intervals: Vec<(DateTime<Utc>, DateTime<Utc>)>) -> i64 {
    intervals.sort();
    let mut total = 0;
    let mut current: Option<(DateTime<Utc>, DateTime<Utc>)> = None;
    for (from, to) in intervals {
        if to <= from {
            continue;
        }
        match current {
            Some((start, end)) if from <= end => current = Some((start, end.max(to))),
            Some((start, end)) => {
                total += (end - start).num_seconds();
                current = Some((from, to));
            }
            None => current = Some((from, to)),
        }
    }
    if let Some((start, end)) = current {
        total += (end - start).num_seconds();
    }
    total
}

/// The measures of one task from what happened before `until`. `None` when no
/// attempt started before `until`.
pub fn measure_task(
    facts: &TaskFacts,
    prices: &[Price],
    until: DateTime<Utc>,
) -> Option<TaskMeasure> {
    let mut attempts: Vec<&AttemptFacts> = facts
        .attempts
        .iter()
        .filter(|attempt| attempt.started_at < until)
        .collect();
    attempts.sort_by_key(|attempt| attempt.started_at);
    let started_at = attempts.first()?.started_at;
    let before = |at: &DateTime<Utc>| *at < until;
    let since = |at: DateTime<Utc>| (at - started_at).num_seconds().max(0);

    let mut verdicts: Vec<_> = facts.verdicts.iter().filter(|(_, at)| before(at)).collect();
    verdicts.sort_by_key(|(_, at)| *at);
    let mut remote: Vec<_> = facts.remote.iter().filter(|(_, at)| before(at)).collect();
    remote.sort_by_key(|(_, at)| *at);
    let verdict = verdicts.last().map(|(verdict, _)| *verdict);
    let state = remote.last().map(|(state, _)| *state);
    let ended = |attempt: &&AttemptFacts| attempt.finished_at.filter(before);
    let produced = attempts
        .iter()
        .filter(|attempt| attempt.produced_change)
        .filter_map(ended)
        .min();
    let delivered = attempts
        .iter()
        .filter(|attempt| attempt.delivered)
        .filter_map(ended)
        .min();
    let worked = produced.is_some() || delivered.is_some();
    let disposition = disposition(verdict, state, worked);
    let settled_at = match disposition {
        Disposition::Unresolved | Disposition::Unknown => None,
        _ if verdict.is_some() => verdicts.last().map(|(_, at)| *at),
        _ => remote.last().map(|(_, at)| *at),
    };

    let reopened = remote
        .windows(2)
        .filter(|pair| pair[0].0 != RemoteState::Open && pair[1].0 == RemoteState::Open)
        .count() as u32;
    // What sends a task back: a rejected decision, or a reviewer declining the change.
    let mut setbacks: Vec<DateTime<Utc>> = attempts
        .iter()
        .flat_map(|attempt| &attempt.approvals)
        .filter(|approval| approval.rejected)
        .filter_map(|approval| approval.decided_at.filter(before))
        .collect();
    setbacks.extend(
        verdicts
            .iter()
            .filter(|(verdict, _)| *verdict == Verdict::Declined)
            .map(|(_, at)| *at),
    );
    let redone = attempts
        .iter()
        .filter(|attempt| setbacks.iter().any(|at| *at <= attempt.started_at))
        .count() as u32;

    let mut measure = TaskMeasure {
        key: facts.key.clone(),
        stable_key: facts.stable_key,
        code_host: facts.code_host.clone(),
        instance: facts.instance.clone(),
        change: facts.change.clone(),
        partial: facts.partial,
        disposition,
        merged: state == Some(RemoteState::Merged),
        started_at,
        attempts: attempts.len() as u32,
        retries: attempts.len() as u32 - 1,
        executions: 0,
        failed_executions: 0,
        first_result_seconds: produced.map(since),
        delivery_seconds: delivered.map(since),
        resolution_seconds: settled_at.map(since),
        wait_seconds: 0,
        active_human_seconds: None,
        decisions_requested: 0,
        decisions_made: 0,
        decisions_rejected: 0,
        decisions_pending: 0,
        interventions: 0,
        rework: redone + reopened,
        reopened,
        corrective_edits: None,
        input_tokens: 0,
        output_tokens: 0,
        executions_with_usage: 0,
        cost: Cost::default(),
    };
    let mut waits = Vec::new();
    for (index, attempt) in attempts.iter().enumerate() {
        if index > 0 && attempt.by_person {
            measure.interventions += 1;
        }
        for execution in attempt
            .executions
            .iter()
            .filter(|execution| execution.created_at < until)
        {
            measure.executions += 1;
            measure.failed_executions += u32::from(execution.failed);
            if execution.input_tokens.is_some() || execution.output_tokens.is_some() {
                measure.executions_with_usage += 1;
            }
            measure.input_tokens += execution.input_tokens.unwrap_or(0);
            measure.output_tokens += execution.output_tokens.unwrap_or(0);
            measure.cost.add(&cost_of(execution, prices));
        }
        for approval in attempt
            .approvals
            .iter()
            .filter(|approval| approval.requested_at < until)
        {
            measure.decisions_requested += 1;
            let decided = approval.decided_at.filter(before);
            match decided {
                Some(_) => {
                    measure.decisions_made += u32::from(approval.by_person);
                    measure.decisions_rejected += u32::from(approval.rejected);
                }
                None => measure.decisions_pending += 1,
            }
            waits.push((approval.requested_at, decided.unwrap_or(until)));
        }
    }
    measure.interventions += facts.actions.iter().filter(|at| before(at)).count() as u32;
    measure.wait_seconds = covered(waits);
    Some(measure)
}

fn median(mut values: Vec<u32>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        f64::from(values[middle])
    } else {
        f64::from(values[middle - 1] + values[middle]) / 2.0
    })
}

/// The sums over tasks. Each task is counted once: the caller passes one measure per
/// task key.
pub fn aggregate(tasks: &[TaskMeasure]) -> Aggregate {
    let mut by_disposition: BTreeMap<String, u32> = Disposition::ALL
        .iter()
        .map(|disposition| (disposition.as_str().to_string(), 0))
        .collect();
    let mut cost = Cost::default();
    // A task without a change request is its own change.
    let change = |task: &TaskMeasure| {
        task.change
            .clone()
            .unwrap_or_else(|| format!("task:{}", task.key))
    };
    let mut accepted = BTreeSet::new();
    let mut merged = BTreeSet::new();
    for task in tasks {
        *by_disposition
            .entry(task.disposition.as_str().to_string())
            .or_default() += 1;
        if task.disposition == Disposition::AcceptedByHuman {
            accepted.insert(change(task));
        }
        if task.merged {
            merged.insert(change(task));
        }
        cost.add(&task.cost);
    }
    let sum = |value: fn(&TaskMeasure) -> u32| tasks.iter().map(value).sum::<u32>();
    let accepted_changes = accepted.len() as u32;
    let per_change = if accepted_changes == 0 {
        CostPerAcceptedChange {
            by_currency: BTreeMap::new(),
            no_value: Some(NoValue::NoAcceptedChange),
            lower_bound: !cost.complete(),
        }
    } else if cost.by_currency.is_empty() {
        CostPerAcceptedChange {
            by_currency: BTreeMap::new(),
            no_value: Some(NoValue::NoKnownCost),
            lower_bound: !cost.complete(),
        }
    } else {
        let count = i64::from(accepted_changes);
        CostPerAcceptedChange {
            by_currency: cost
                .by_currency
                .iter()
                .map(|(currency, money)| (currency.clone(), (money.total() + count / 2) / count))
                .collect(),
            no_value: None,
            lower_bound: !cost.complete(),
        }
    };
    Aggregate {
        tasks: tasks.len() as u32,
        by_disposition,
        accepted_changes,
        merged_changes: merged.len() as u32,
        attempts: sum(|task| task.attempts),
        retries: sum(|task| task.retries),
        executions: sum(|task| task.executions),
        failed_executions: sum(|task| task.failed_executions),
        decisions_requested: sum(|task| task.decisions_requested),
        decisions_made: sum(|task| task.decisions_made),
        decisions_rejected: sum(|task| task.decisions_rejected),
        interventions: sum(|task| task.interventions),
        rework: sum(|task| task.rework),
        reopened: sum(|task| task.reopened),
        wait_seconds: tasks.iter().map(|task| task.wait_seconds).sum(),
        median_decisions_per_accepted_task: median(
            tasks
                .iter()
                .filter(|task| task.disposition == Disposition::AcceptedByHuman)
                .map(|task| task.decisions_made)
                .collect(),
        ),
        input_tokens: tasks.iter().map(|task| task.input_tokens).sum(),
        output_tokens: tasks.iter().map(|task| task.output_tokens).sum(),
        executions_with_usage: sum(|task| task.executions_with_usage),
        cost,
        cost_per_accepted_change: per_change,
        partial_tasks: tasks.iter().filter(|task| task.partial).count() as u32,
        unstable_keys: tasks.iter().filter(|task| !task.stable_key).count() as u32,
    }
}

/// The aggregate of one code host instance.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    /// `github`, `gitlab`, or `None` for tasks that name no code host.
    pub code_host: Option<String>,
    /// The instance's origin. `None` when the task's records do not name one.
    pub instance: Option<String>,
    pub aggregate: Aggregate,
}

/// One aggregate per code host and instance. A change request that two instances
/// could both number the same is never merged across them: its key names the instance.
pub fn segments(tasks: &[TaskMeasure]) -> Vec<Segment> {
    let mut groups: BTreeMap<(Option<String>, Option<String>), Vec<TaskMeasure>> = BTreeMap::new();
    for task in tasks {
        groups
            .entry((task.code_host.clone(), task.instance.clone()))
            .or_default()
            .push(task.clone());
    }
    groups
        .into_iter()
        .map(|((code_host, instance), tasks)| Segment {
            code_host,
            instance,
            aggregate: aggregate(&tasks),
        })
        .collect()
}
