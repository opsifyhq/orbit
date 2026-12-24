//! Not used yet, except [`Subject`] (#760).
//!
//! Deterministic read-only correlation. The incident ledger owns durable admission.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subject {
    pub connection: Uuid,
    pub namespace: String,
    pub pod_uid: String,
    pub revision: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Warning,
    CurrentLog,
    PreviousLog,
    Metrics,
    Rollout,
    Image,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Finding {
    Normal,
    Abnormal,
    Unavailable,
}
#[derive(Clone, Debug)]
pub struct Fact {
    pub subject: Subject,
    pub artifact: Uuid,
    pub time: DateTime<Utc>,
    pub source: Source,
    pub finding: Finding,
}
#[derive(Debug)]
pub struct Diagnosis {
    pub report: Report,
    pub evidence: BTreeSet<Uuid>,
}
/// A readiness incident already admitted by the observer. The caller must
/// establish the ownership chain to the affected pod before supplying facts.
pub struct ReadinessIncident {
    pub subject: Subject,
    pub deployment_uid: Uuid,
    pub generation: u64,
    pub artifact: Uuid,
    pub observed_at: DateTime<Utc>,
    pub desired: u32,
    pub available: u32,
}

impl ReadinessIncident {
    pub fn report(
        &self,
        period: &Period,
        facts: &[Fact],
        already_handled: &BTreeSet<Uuid>,
        can_read: impl Fn(Uuid) -> bool,
    ) -> Result<Option<Diagnosis>, &'static str> {
        if self.deployment_uid.is_nil()
            || self.generation == 0
            || self.artifact.is_nil()
            || self.available >= self.desired
            || self.observed_at < period.start
            || self.observed_at >= period.end
            || facts.iter().any(|f| f.artifact == self.artifact)
            || !can_read(self.artifact)
        {
            return Err("unconfirmed Deployment evidence");
        }
        if already_handled.contains(&self.artifact) {
            return Ok(None);
        }
        correlate(
            &self.subject,
            period,
            facts,
            already_handled,
            can_read,
            Some(self),
        )
    }
}

/// A warning-only diagnosis requires two distinct warnings on one revision.
pub fn diagnose(
    subject: &Subject,
    period: &Period,
    facts: &[Fact],
    already_handled: &BTreeSet<Uuid>,
    can_read: impl Fn(Uuid) -> bool,
) -> Result<Option<Diagnosis>, &'static str> {
    correlate(subject, period, facts, already_handled, can_read, None)
}

fn correlate(
    subject: &Subject,
    period: &Period,
    facts: &[Fact],
    already_handled: &BTreeSet<Uuid>,
    can_read: impl Fn(Uuid) -> bool,
    incident: Option<&ReadinessIncident>,
) -> Result<Option<Diagnosis>, &'static str> {
    let identifier = |value: &str| {
        !value.is_empty()
            && value.len() <= 253
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    if subject.connection.is_nil()
        || !identifier(&subject.pod_uid)
        || !identifier(&subject.namespace)
        || !identifier(&subject.revision)
        || facts.len() > 1000
        || period.start >= period.end
    {
        return Err("invalid incident scope");
    }
    let mut seen = BTreeMap::new();
    let mut signals: BTreeMap<Source, BTreeSet<Finding>> = BTreeMap::new();
    let mut warnings = BTreeSet::new();
    for f in facts {
        if &f.subject != subject || f.time < period.start || f.time >= period.end {
            continue;
        }
        if f.artifact.is_nil() || !can_read(f.artifact) {
            return Err("evidence unavailable");
        }
        let identity = (f.source, f.finding, f.time);
        if seen
            .insert(f.artifact, identity)
            .is_some_and(|p| p != identity)
        {
            return Err("conflicting artifact");
        }
        if f.source == Source::Warning
            && f.finding == Finding::Abnormal
            && !already_handled.contains(&f.artifact)
        {
            warnings.insert(f.artifact);
        }
        signals.entry(f.source).or_default().insert(f.finding);
    }
    if incident.is_none() && warnings.len() < 2 {
        return Ok(None);
    }
    let mut unknown = false;
    let mut conflicting = false;
    let mut abnormal = false;
    let mut details = vec![format!("{} distinct new warnings", warnings.len())];
    for (kind, name) in [
        (Source::PreviousLog, "Previous logs"),
        (Source::CurrentLog, "Current logs"),
        (Source::Metrics, "Service metrics"),
        (Source::Rollout, "Rollout change"),
        (Source::Image, "Image change"),
    ] {
        let result = match signals.get(&kind) {
            Some(set) if set.len() > 1 => {
                conflicting = true;
                "conflicting evidence"
            }
            Some(set) if set.contains(&Finding::Normal) => "no anomaly observed",
            Some(set) if set.contains(&Finding::Abnormal) => {
                abnormal = true;
                "anomaly observed"
            }
            _ => {
                unknown = true;
                "unavailable"
            }
        };
        details.push(format!("{name} — {result}"));
    }
    let recommendation = if conflicting || unknown {
        "Low confidence. Escalate missing or conflicting evidence to the workload owner. Take no corrective action."
    } else if abnormal {
        "Correlated anomalies warrant review. Compare the rollout with the last known healthy revision. A causal link is unproven. Escalate to the workload owner."
    } else {
        "No corroborating anomaly. Continue observation without intervention."
    };
    let mut evidence: BTreeSet<_> = seen.into_keys().collect();
    let title = if let Some(i) = incident {
        details.insert(
            0,
            format!(
                "Deployment UID {}, generation {}, had {} of {} replicas available at {}.",
                i.deployment_uid, i.generation, i.available, i.desired, i.observed_at
            ),
        );
        evidence.insert(i.artifact);
        "Deployment readiness failure"
    } else {
        "Recurring workload warnings"
    };
    let mut report = Report {
        title: title.into(),
        sections: vec![
            ReportSection {
                heading: "Affected scope".into(),
                body: format!(
                    "Connection {}, namespace {}, pod UID {}, revision {}. {} to {}.",
                    subject.connection,
                    subject.namespace,
                    subject.pod_uid,
                    subject.revision,
                    period.start,
                    period.end
                ),
            },
            ReportSection {
                heading: "Observations".into(),
                body: details.join("\n"),
            },
            ReportSection {
                heading: "Assessment and next steps".into(),
                body: recommendation.into(),
            },
        ],
    };
    if incident.is_some() {
        report.sections.push(ReportSection {
            heading:"Hypothesis".into(),
            body:"A readiness check may be failing. The observations do not establish a cause or confirm recovery.".into(),
        });
        // The digest covers the sorted evidence IDs. Never embed raw messages.
        for group in evidence
            .iter()
            .map(Uuid::to_string)
            .collect::<Vec<_>>()
            .chunks(250)
        {
            report.sections.push(ReportSection {
                heading: "Evidence references".into(),
                body: group.join("\n"),
            });
        }
    }
    crate::artifact::admit("report", 1, &serde_json::json!(&report))
        .map_err(|_| "report outside limits")?;
    Ok(Some(Diagnosis { report, evidence }))
}

#[test]
fn suppress_replay_replacement_and_unrelated_namespaces() {
    let subject = Subject {
        connection: Uuid::now_v7(),
        namespace: "one".into(),
        pod_uid: "old".into(),
        revision: "a".into(),
    };
    let period = Period::daily(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), "UTC").unwrap();
    let warning = Fact {
        subject: subject.clone(),
        time: period.start,
        artifact: Uuid::now_v7(),
        source: Source::Warning,
        finding: Finding::Abnormal,
    };
    let mut facts = vec![warning.clone(), warning.clone()];
    for ns in ["two", "three", "one"] {
        let mut unrelated = warning.clone();
        unrelated.subject.namespace = ns.into();
        unrelated.subject.pod_uid = "replacement".into();
        unrelated.artifact = Uuid::now_v7();
        facts.push(unrelated);
    }
    let run = |facts: &[Fact], seen: &BTreeSet<Uuid>| {
        diagnose(&subject, &period, facts, seen, |_| true).unwrap()
    };
    assert!(run(&facts, &BTreeSet::new()).is_none());
    facts.push(Fact {
        artifact: Uuid::now_v7(),
        ..warning
    });
    let result = run(&facts, &BTreeSet::new()).unwrap();
    assert_eq!(result.evidence.len(), 2);
    assert!(result.report.sections[2].body.contains("Low confidence"));
    assert!(run(&facts, &result.evidence).is_none());
    assert!(diagnose(&subject, &period, &facts, &BTreeSet::new(), |_| false).is_err());
}

#[test]
fn readiness_reports_cover_partial_evidence_without_inventing_warnings() {
    let period = Period::daily(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), "UTC").unwrap();
    let mut incident = ReadinessIncident {
        subject: Subject {
            connection: Uuid::now_v7(),
            namespace: "demo".into(),
            pod_uid: "pod-a".into(),
            revision: "abc".into(),
        },
        deployment_uid: Uuid::now_v7(),
        generation: 2,
        artifact: Uuid::now_v7(),
        observed_at: period.start,
        desired: 2,
        available: 1,
    };
    let facts = [Source::CurrentLog, Source::PreviousLog, Source::Image].map(|source| Fact {
        subject: incident.subject.clone(),
        time: period.start,
        artifact: Uuid::now_v7(),
        source,
        finding: Finding::Abnormal,
    });
    let render = |i: &ReadinessIncident| i.report(&period, &facts, &BTreeSet::new(), |_| true);
    let diagnosis = render(&incident).unwrap().unwrap();
    assert_eq!(diagnosis.evidence.len(), 4);
    let text = serde_json::to_string(&diagnosis.report).unwrap();
    for part in [
        "Previous logs",
        "Current logs",
        "Image change",
        "Service metrics — unavailable",
        "Low confidence",
        "1 of 2",
        "0 distinct new warnings",
    ] {
        assert!(text.contains(part), "{part}");
    }
    incident.observed_at = period.end;
    assert!(render(&incident).is_err());
    incident.observed_at = period.start;
    incident.available = 2;
    assert!(render(&incident).is_err());
}
