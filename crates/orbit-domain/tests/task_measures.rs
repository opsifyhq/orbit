//! The deterministic dataset of #670. Every expected number is worked out by hand in
//! `docs/architecture/task-measures.md` ("The dataset"); this file holds the same
//! facts and the same totals.

use chrono::{DateTime, Duration, TimeZone, Utc};
use orbit_domain::measures::{
    aggregate, measure_task, segments, ApprovalFacts, AttemptFacts, CostBasis, Disposition,
    ExecutionFacts, NoValue, Price, RemoteState, TaskFacts, TaskMeasure, Verdict,
};

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 2, 9, 0, 0).unwrap()
}
/// Minutes after the start of the dataset.
fn m(minutes: i64) -> DateTime<Utc> {
    t0() + Duration::minutes(minutes)
}
const DAY: i64 = 24 * 60;

fn prices() -> Vec<Price> {
    let line = |model: &str, basis, version: &str, input, output, from| Price {
        model: model.into(),
        basis,
        currency: "EUR".into(),
        version: version.into(),
        input_micros_per_million: input,
        output_micros_per_million: output,
        effective_from: from,
    };
    vec![
        // 3.00 and 15.00 per million tokens, then 4.00 and 20.00 from day 3.
        line(
            "anthropic/sonnet",
            CostBasis::Metered,
            "2026-11",
            3_000_000,
            15_000_000,
            m(-DAY),
        ),
        line(
            "anthropic/sonnet",
            CostBasis::Metered,
            "2026-12",
            4_000_000,
            20_000_000,
            m(3 * DAY),
        ),
        // An estimate of internal compute: 0.20 per million tokens either way.
        line(
            "local/qwen",
            CostBasis::Estimated,
            "2026-11",
            200_000,
            200_000,
            m(-DAY),
        ),
        line(
            "acme/flat",
            CostBasis::Subscription,
            "2026-11",
            0,
            0,
            m(-DAY),
        ),
    ]
}

fn run(at: i64, model: Option<&str>, tokens: Option<(i64, i64)>, failed: bool) -> ExecutionFacts {
    ExecutionFacts {
        created_at: m(at),
        failed,
        input_tokens: tokens.map(|(input, _)| input),
        output_tokens: tokens.map(|(_, output)| output),
        model: model.map(str::to_string),
    }
}
fn decision(requested: i64, decided: Option<i64>, rejected: bool) -> ApprovalFacts {
    ApprovalFacts {
        requested_at: m(requested),
        decided_at: decided.map(m),
        by_person: decided.is_some(),
        rejected,
    }
}
fn attempt(start: i64, end: i64) -> AttemptFacts {
    AttemptFacts {
        started_at: m(start),
        finished_at: Some(m(end)),
        ..Default::default()
    }
}
fn delivered(start: i64, end: i64) -> AttemptFacts {
    AttemptFacts {
        produced_change: true,
        delivered: true,
        ..attempt(start, end)
    }
}
fn task(key: &str, host: &str, instance: Option<&str>, change: Option<&str>) -> TaskFacts {
    TaskFacts {
        key: key.into(),
        stable_key: true,
        code_host: Some(host.into()),
        instance: instance.map(str::to_string),
        change: change.map(str::to_string),
        ..Default::default()
    }
}

const GITHUB: &str = "https://github.com";
const ONE: &str = "https://gitlab.one.example";
const TWO: &str = "https://gitlab.two.example";

/// Seven tasks. The same issue number 12 appears on three instances.
fn dataset() -> Vec<TaskFacts> {
    // A: rejected once, restarted by a person, accepted, later merged.
    let mut a = task(
        "org:github:https://github.com:1#12",
        "github",
        Some(GITHUB),
        Some("github:https://github.com:9001"),
    );
    a.attempts = vec![
        AttemptFacts {
            executions: vec![run(
                0,
                Some("anthropic/sonnet"),
                Some((100_000, 10_000)),
                true,
            )],
            approvals: vec![decision(10, Some(25), true)],
            ..attempt(0, 30)
        },
        AttemptFacts {
            by_person: true,
            executions: vec![run(
                60,
                Some("anthropic/sonnet"),
                Some((200_000, 20_000)),
                false,
            )],
            approvals: vec![decision(70, Some(80), false), decision(85, Some(95), false)],
            ..delivered(60, 100)
        },
    ];
    a.verdicts = vec![(Verdict::Accepted, m(200))];
    a.remote = vec![(RemoteState::Open, m(100)), (RemoteState::Merged, m(300))];

    // B and C: two issues closed by one merge request on the first GitLab instance.
    let shared = "gitlab:https://gitlab.one.example:5001";
    let mut b = task(
        "org:gitlab:https://gitlab.one.example:7#12",
        "gitlab",
        Some(ONE),
        Some(shared),
    );
    b.attempts = vec![AttemptFacts {
        executions: vec![run(
            10,
            Some("local/qwen"),
            Some((1_000_000, 500_000)),
            false,
        )],
        approvals: vec![decision(20, Some(40), false)],
        ..delivered(10, 50)
    }];
    b.verdicts = vec![(Verdict::Accepted, m(400))];
    b.remote = vec![(RemoteState::Open, m(50))];
    let mut c = task(
        "org:gitlab:https://gitlab.one.example:7#13",
        "gitlab",
        Some(ONE),
        Some(shared),
    );
    c.attempts = vec![AttemptFacts {
        // The harness chose the model: tokens are known, the price is not.
        executions: vec![run(15, None, Some((50_000, 5_000)), false)],
        ..delivered(15, 55)
    }];
    c.verdicts = vec![(Verdict::Accepted, m(400))];
    c.remote = vec![(RemoteState::Open, m(55))];

    // D: project 7, issue 12 again, on the second GitLab instance. Rejected, then given up.
    let mut d = task(
        "org:gitlab:https://gitlab.two.example:7#12",
        "gitlab",
        Some(TWO),
        None,
    );
    d.attempts = vec![AttemptFacts {
        executions: vec![run(20, Some("acme/flat"), Some((10_000, 1_000)), true)],
        approvals: vec![decision(25, Some(40), true)],
        ..attempt(20, 45)
    }];
    d.verdicts = vec![(Verdict::Abandoned, m(500))];

    // E: closed, reopened and merged, and nobody recorded a verdict.
    let mut e = task(
        "org:github:https://github.com:1#14",
        "github",
        Some(GITHUB),
        Some("github:https://github.com:9002"),
    );
    e.attempts = vec![AttemptFacts {
        executions: vec![run(30, Some("anthropic/sonnet"), Some((100_000, 0)), false)],
        ..delivered(30, 70)
    }];
    e.remote = vec![
        (RemoteState::Open, m(70)),
        (RemoteState::Closed, m(120)),
        (RemoteState::Open, m(180)),
        (RemoteState::Merged, m(240)),
    ];

    // F: cancelled, then started again by a person four days later, at the new price.
    // The repository was renamed in between: the key holds its id, so it is one task.
    let mut f = task(
        "org:github:https://github.com:2#3",
        "github",
        Some(GITHUB),
        Some("github:https://github.com:9003"),
    );
    // A person cancels the first attempt as it ends.
    f.actions = vec![m(60)];
    f.attempts = vec![
        AttemptFacts {
            executions: vec![run(40, Some("anthropic/sonnet"), None, false)],
            ..attempt(40, 60)
        },
        AttemptFacts {
            by_person: true,
            executions: vec![run(
                4 * DAY,
                Some("anthropic/sonnet"),
                Some((100_000, 10_000)),
                false,
            )],
            ..delivered(4 * DAY, 4 * DAY + 30)
        },
    ];
    f.remote = vec![(RemoteState::Open, m(4 * DAY + 30))];

    // G: queued by hand, no stable key, a model without a price, a decision nobody
    // made, and attempts in a team the caller may not see.
    let mut g = task("item:0195-g", "github", None, None);
    g.stable_key = false;
    g.partial = true;
    g.attempts = vec![AttemptFacts {
        produced_change: true,
        executions: vec![run(50, Some("other/unpriced"), Some((1_000, 1_000)), false)],
        approvals: vec![decision(60, None, false)],
        ..attempt(50, 80)
    }];

    vec![a, b, c, d, e, f, g]
}

fn measured(until: DateTime<Utc>) -> Vec<TaskMeasure> {
    dataset()
        .iter()
        .filter_map(|facts| measure_task(facts, &prices(), until))
        .collect()
}

#[test]
fn each_task_measures_what_the_dictionary_says() {
    let tasks = measured(m(7 * DAY));
    assert_eq!(tasks.len(), 7);
    let [a, b, c, d, e, f, g] = <[TaskMeasure; 7]>::try_from(tasks).unwrap();

    // A: 0.45 for the failed attempt and 0.90 for the second, both metered.
    assert_eq!(a.disposition, Disposition::AcceptedByHuman);
    assert!(a.merged);
    assert_eq!(
        (a.attempts, a.retries, a.executions, a.failed_executions),
        (2, 1, 2, 1)
    );
    assert_eq!(a.first_result_seconds, Some(100 * 60));
    assert_eq!(a.delivery_seconds, Some(100 * 60));
    assert_eq!(a.resolution_seconds, Some(200 * 60));
    // 10 to 25, 70 to 80 and 85 to 95: 35 minutes of waiting.
    assert_eq!(a.wait_seconds, 35 * 60);
    assert_eq!(a.active_human_seconds, None);
    assert_eq!(
        (
            a.decisions_requested,
            a.decisions_made,
            a.decisions_rejected,
            a.decisions_pending
        ),
        (3, 3, 1, 0)
    );
    assert_eq!((a.interventions, a.rework, a.reopened), (1, 1, 0));
    assert_eq!(a.corrective_edits, None);
    assert_eq!((a.input_tokens, a.output_tokens), (300_000, 30_000));
    assert_eq!(a.cost.by_currency["EUR"].metered_micros, 1_350_000);
    assert!(a.cost.complete());

    // B: an estimate of 0.20 + 0.10.
    assert_eq!(b.disposition, Disposition::AcceptedByHuman);
    assert!(!b.merged);
    assert_eq!(b.cost.by_currency["EUR"].estimated_micros, 300_000);
    assert_eq!(b.cost.by_currency["EUR"].metered_micros, 0);
    assert_eq!(b.wait_seconds, 20 * 60);

    // C: tokens without a price. Unknown, and no amount at all.
    assert_eq!(c.disposition, Disposition::AcceptedByHuman);
    assert_eq!((c.input_tokens, c.executions_with_usage), (50_000, 1));
    assert!(c.cost.by_currency.is_empty());
    assert_eq!(c.cost.unknown_executions, 1);
    assert!(!c.cost.complete());

    // D: a subscription is neither priced nor free.
    assert_eq!(d.disposition, Disposition::Abandoned);
    assert_eq!(d.first_result_seconds, None);
    assert_eq!(d.resolution_seconds, Some(480 * 60));
    assert!(d.cost.by_currency.is_empty());
    assert_eq!(
        (d.cost.subscription_executions, d.cost.unknown_executions),
        (1, 0)
    );
    assert!(!d.cost.complete());

    // E: merged is not accepted, and the reopening is rework.
    assert_eq!(e.disposition, Disposition::Merged);
    assert!(e.merged);
    assert_eq!((e.reopened, e.rework), (1, 1));
    assert_eq!(e.resolution_seconds, Some(210 * 60));
    assert_eq!(e.cost.by_currency["EUR"].metered_micros, 300_000);

    // F: the second attempt runs under the later price list: 0.40 + 0.20.
    assert_eq!(f.disposition, Disposition::Unresolved);
    assert_eq!((f.attempts, f.interventions, f.rework), (2, 2, 0));
    assert_eq!(f.executions_with_usage, 1);
    assert_eq!(f.cost.by_currency["EUR"].metered_micros, 600_000);
    assert_eq!(
        (f.cost.priced_executions, f.cost.unknown_executions),
        (1, 1)
    );
    assert!(f.cost.pricing_versions.contains("2026-12"));
    assert_eq!(f.delivery_seconds, Some((4 * DAY + 30 - 40) * 60));

    // G: the decision is still waiting when the window ends.
    assert_eq!(g.disposition, Disposition::Unresolved);
    assert_eq!(
        (g.decisions_requested, g.decisions_made, g.decisions_pending),
        (1, 0, 1)
    );
    assert_eq!(g.wait_seconds, (7 * DAY - 60) * 60);
    assert_eq!(g.delivery_seconds, None);
    assert_eq!(g.first_result_seconds, Some(30 * 60));
    assert!(g.partial && !g.stable_key);
}

#[test]
fn the_totals_match_the_hand_count() {
    let tasks = measured(m(7 * DAY));
    let total = aggregate(&tasks);
    assert_eq!(total.tasks, 7);
    let count = |disposition: Disposition| total.by_disposition[disposition.as_str()];
    assert_eq!(count(Disposition::AcceptedByHuman), 3);
    assert_eq!(count(Disposition::Merged), 1);
    assert_eq!(count(Disposition::Declined), 0);
    assert_eq!(count(Disposition::Abandoned), 1);
    assert_eq!(count(Disposition::Unresolved), 2);
    assert_eq!(count(Disposition::Unknown), 0);
    // Three accepted tasks, two changes: B and C share a merge request.
    assert_eq!(total.accepted_changes, 2);
    // A and E are merged. Only A was accepted.
    assert_eq!(total.merged_changes, 2);
    assert_eq!((total.attempts, total.retries), (9, 2));
    assert_eq!((total.executions, total.failed_executions), (9, 2));
    assert_eq!(
        (
            total.decisions_requested,
            total.decisions_made,
            total.decisions_rejected
        ),
        (6, 5, 2)
    );
    assert_eq!(
        (total.interventions, total.rework, total.reopened),
        (3, 2, 1)
    );
    assert_eq!(total.wait_seconds, (35 + 20 + 15 + 7 * DAY - 60) * 60);
    // Accepted tasks took 3, 1 and 0 decisions.
    assert_eq!(total.median_decisions_per_accepted_task, Some(1.0));
    assert_eq!(
        (total.input_tokens, total.output_tokens),
        (1_561_000, 547_000)
    );
    assert_eq!(total.executions_with_usage, 8);
    let eur = total.cost.by_currency["EUR"];
    assert_eq!(
        (eur.metered_micros, eur.estimated_micros),
        (2_250_000, 300_000)
    );
    assert_eq!(
        (
            total.cost.priced_executions,
            total.cost.subscription_executions,
            total.cost.unknown_executions
        ),
        (5, 1, 3)
    );
    assert_eq!(
        total.cost.pricing_versions.iter().collect::<Vec<_>>(),
        ["2026-11", "2026-12"]
    );
    // 2.55 for everything, the failed and abandoned work included, over two changes.
    assert_eq!(total.cost_per_accepted_change.by_currency["EUR"], 1_275_000);
    assert_eq!(total.cost_per_accepted_change.no_value, None);
    assert!(total.cost_per_accepted_change.lower_bound);
    assert_eq!((total.partial_tasks, total.unstable_keys), (1, 1));

    // Computed again, the same numbers.
    assert_eq!(aggregate(&measured(m(7 * DAY))), total);
}

#[test]
fn instances_are_segments_and_never_share_a_task_or_a_change() {
    let found = segments(&measured(m(7 * DAY)));
    let of = |host: &str, instance: Option<&str>| {
        found
            .iter()
            .find(|segment| {
                segment.code_host.as_deref() == Some(host)
                    && segment.instance.as_deref() == instance
            })
            .map(|segment| &segment.aggregate)
            .unwrap()
    };
    assert_eq!(found.len(), 4);
    // Issue 12 of project 7 is one task on each GitLab instance.
    let one = of("gitlab", Some(ONE));
    assert_eq!((one.tasks, one.accepted_changes), (2, 1));
    assert_eq!(one.cost.by_currency["EUR"].estimated_micros, 300_000);
    assert_eq!(one.cost_per_accepted_change.by_currency["EUR"], 300_000);
    assert!(one.cost_per_accepted_change.lower_bound);
    let two = of("gitlab", Some(TWO));
    assert_eq!((two.tasks, two.accepted_changes), (1, 0));
    // Nothing accepted: no ratio, and the reason is said.
    assert!(two.cost_per_accepted_change.by_currency.is_empty());
    assert_eq!(
        two.cost_per_accepted_change.no_value,
        Some(NoValue::NoAcceptedChange)
    );
    let github = of("github", Some(GITHUB));
    assert_eq!(
        (github.tasks, github.accepted_changes, github.merged_changes),
        (3, 1, 2)
    );
    assert_eq!(github.cost.by_currency["EUR"].metered_micros, 2_250_000);
    assert_eq!(of("github", None).tasks, 1);
    // The segments add up to the whole.
    assert_eq!(
        found
            .iter()
            .map(|segment| segment.aggregate.tasks)
            .sum::<u32>(),
        7
    );
}

#[test]
fn a_window_ends_before_its_boundary_and_does_not_change_afterwards() {
    let all = dataset();
    let a = &all[0];
    // At minute 100 the second attempt has not ended: nothing is delivered, and the
    // verdict and the merge are in the future.
    let early = measure_task(a, &prices(), m(100)).unwrap();
    assert_eq!(early.disposition, Disposition::Unknown);
    assert_eq!(
        (early.first_result_seconds, early.resolution_seconds),
        (None, None)
    );
    assert_eq!((early.attempts, early.decisions_made), (2, 3));
    assert!(!early.merged);
    // One second later the attempt has ended and the change request is open.
    let later = measure_task(a, &prices(), m(100) + Duration::seconds(1)).unwrap();
    assert_eq!(later.disposition, Disposition::Unresolved);
    assert_eq!(later.first_result_seconds, Some(6000));
    // A decision that is waiting at the boundary is counted as waiting up to it.
    let waiting = measure_task(a, &prices(), m(75)).unwrap();
    assert_eq!(
        (waiting.decisions_requested, waiting.decisions_pending),
        (2, 1)
    );
    assert_eq!(waiting.wait_seconds, (15 + 5) * 60);
    // A task that starts at the boundary is not in the window.
    assert!(measure_task(a, &prices(), m(0)).is_none());
    // What happened after the window does not reach back into it.
    let mut replayed = a.clone();
    replayed.verdicts.push((Verdict::Declined, m(8 * DAY)));
    replayed.remote.push((RemoteState::Open, m(9 * DAY)));
    assert_eq!(
        measure_task(&replayed, &prices(), m(7 * DAY)),
        measure_task(a, &prices(), m(7 * DAY))
    );
}

#[test]
fn a_ratio_without_a_denominator_or_a_cost_has_no_value() {
    let tasks = measured(m(7 * DAY));
    // D alone: nothing accepted.
    let none = aggregate(&tasks[3..4]);
    assert_eq!(
        none.cost_per_accepted_change.no_value,
        Some(NoValue::NoAcceptedChange)
    );
    assert_eq!(none.median_decisions_per_accepted_task, None);
    // C alone: accepted, and nothing could be priced. Not zero.
    let unpriced = aggregate(&tasks[2..3]);
    assert_eq!(unpriced.accepted_changes, 1);
    assert_eq!(
        unpriced.cost_per_accepted_change.no_value,
        Some(NoValue::NoKnownCost)
    );
    assert!(unpriced.cost_per_accepted_change.by_currency.is_empty());
    assert!(unpriced.cost_per_accepted_change.lower_bound);
    // No tasks at all.
    let empty = aggregate(&[]);
    assert_eq!(empty.tasks, 0);
    assert_eq!(empty.by_disposition.len(), 6);
    assert_eq!(
        empty.cost_per_accepted_change.no_value,
        Some(NoValue::NoAcceptedChange)
    );
    assert!(!empty.cost_per_accepted_change.lower_bound);
}

#[test]
fn a_later_verdict_replaces_an_earlier_one_and_a_reviewer_outranks_the_code_host() {
    let mut facts = dataset().remove(4);
    // E is merged. A reviewer declines it afterwards: declined, and still merged.
    facts.verdicts = vec![(Verdict::Declined, m(260))];
    let declined = measure_task(&facts, &prices(), m(7 * DAY)).unwrap();
    assert_eq!(declined.disposition, Disposition::Declined);
    assert!(declined.merged);
    // The reviewer changes their mind: the latest verdict counts, once.
    facts.verdicts.push((Verdict::Accepted, m(300)));
    let accepted = measure_task(&facts, &prices(), m(7 * DAY)).unwrap();
    assert_eq!(accepted.disposition, Disposition::AcceptedByHuman);
    assert_eq!(aggregate(&[accepted]).accepted_changes, 1);
}
