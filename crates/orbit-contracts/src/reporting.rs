//! Not used yet, except [`diagnosis::Subject`]: ORBIT sends no operational report (#759).
//!
//! Freeze the period and audience before collecting evidence. Rendering never
//! reopens a connection and does not imply destination acceptance.
use crate::artifact::{Report, ReportSection};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Template {
    Compliance,
    ImageInventory,
    Incident,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Period {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub timezone: String,
}
impl Period {
    pub fn daily(day: NaiveDate, zone: &str) -> Result<Self, &'static str> {
        let tz =
            orbit_domain::schedule::parse_timezone(Some(zone)).map_err(|_| "invalid timezone")?;
        let midnight = |date: NaiveDate| {
            tz.from_local_datetime(&date.and_time(chrono::NaiveTime::MIN))
                .single()
                .map(|t| t.to_utc())
                .ok_or("ambiguous or missing midnight")
        };
        Ok(Self {
            start: midnight(day)?,
            end: midnight(day.succ_opt().ok_or("invalid day")?)?,
            timezone: tz.to_string(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    pub period: Period,
    pub template: Template,
    pub audience: Uuid,
    pub required: BTreeSet<Uuid>,
    pub freshness_seconds: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Observation {
    pub observed_at: DateTime<Utc>,
    pub artifact: Uuid,
    pub checked: u32,
    pub exceptions: u32,
    pub partial: bool,
}
#[derive(Debug, PartialEq, Eq, Serialize)]
pub enum Coverage {
    NoData,
    Partial,
    Quiet,
    Findings,
}
#[derive(Debug, Serialize)]
pub struct Summary {
    pub coverage: Coverage,
    pub report: Report,
    pub evidence: BTreeMap<Uuid, Uuid>,
}
impl Plan {
    /// Inputs are already scoped to this occurrence and organization. Check
    /// current audience and artifact access again, including on delivery retry.
    pub fn summarize(
        &self,
        observations: &BTreeMap<Uuid, Observation>,
        can_read: impl Fn(Uuid, Uuid) -> bool,
    ) -> Result<Summary, &'static str> {
        let p = &self.period;
        if p.end <= p.start
            || self.required.is_empty()
            || self.required.len() > 100
            || self.freshness_seconds == 0
            || self.audience.is_nil()
            || orbit_domain::schedule::parse_timezone(Some(&p.timezone)).is_err()
        {
            return Err("invalid report plan");
        }
        if observations.keys().any(|id| !self.required.contains(id)) {
            return Err("unrequested source");
        }
        let mut evidence = BTreeMap::new();
        let mut checked = 0u64;
        let mut exceptions = 0u64;
        let mut incomplete = false;
        for (id, o) in observations {
            if !can_read(self.audience, o.artifact) {
                return Err("audience cannot read evidence");
            }
            if o.exceptions > o.checked {
                return Err("invalid counts");
            }
            if o.observed_at < p.start
                || o.observed_at >= p.end
                || p.end - o.observed_at > chrono::Duration::seconds(self.freshness_seconds.into())
            {
                continue;
            }
            incomplete |= o.partial || o.checked == 0;
            checked += u64::from(o.checked);
            exceptions += u64::from(o.exceptions);
            evidence.insert(*id, o.artifact);
        }
        let coverage = if checked == 0 {
            Coverage::NoData
        } else if incomplete || evidence.len() != self.required.len() {
            Coverage::Partial
        } else if exceptions == 0 {
            Coverage::Quiet
        } else {
            Coverage::Findings
        };
        let (title, unit) = match self.template {
            Template::Compliance => ("Compliance review", "policy checks"),
            Template::ImageInventory => ("Image inventory", "container images"),
            Template::Incident => ("Incident assessment", "observations"),
        };
        let status = match coverage {
            Coverage::NoData => "No usable observations",
            Coverage::Partial => "Incomplete coverage",
            Coverage::Quiet => "No exceptions observed",
            Coverage::Findings => "Exceptions observed",
        };
        let report=Report{title:title.into(),sections:vec![ReportSection{heading:"Period".into(),body:format!("{} to {} (exclusive), reporting zone {}",p.start,p.end,p.timezone)},ReportSection{heading:status.into(),body:format!("{} of {} required sources supplied current evidence. {checked} {unit} reviewed, {exceptions} exceptions.",evidence.len(),self.required.len())}]};
        Ok(Summary {
            coverage,
            report,
            evidence,
        })
    }
}

/// The caller must persist Sending before I/O. After restart reconcile that
/// state using the same receipt key. Never send again on a lost response.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
pub enum Receipt {
    Stored,
    Sending,
    Uncertain,
    Rejected,
    Accepted,
}
impl Receipt {
    pub fn begin(self, authorized: bool) -> Option<Self> {
        (authorized && matches!(self, Self::Stored | Self::Rejected)).then_some(Self::Sending)
    }
    pub fn reconcile(self, accepted: Option<bool>) -> Option<Self> {
        matches!(self, Self::Sending | Self::Uncertain).then_some(match accepted {
            Some(true) => Self::Accepted,
            Some(false) => Self::Rejected,
            None => Self::Uncertain,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn daily_uses_local_midnights() {
        for (month, day, hours) in [(3, 8, 23), (11, 1, 25)] {
            let p = Period::daily(
                NaiveDate::from_ymd_opt(2026, month, day).unwrap(),
                "America/New_York",
            )
            .unwrap();
            assert_eq!((p.end - p.start).num_hours(), hours);
        }
    }
    #[test]
    fn partial_report_and_revocation() {
        let source = Uuid::now_v7();
        let mut plan = Plan {
            template: Template::Compliance,
            period: Period::daily(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(), "UTC").unwrap(),
            audience: Uuid::now_v7(),
            required: BTreeSet::from([source, Uuid::now_v7()]),
            freshness_seconds: 120,
        };
        let mut observations = BTreeMap::new();
        assert_eq!(
            plan.summarize(&observations, |_, _| true).unwrap().coverage,
            Coverage::NoData
        );
        observations.insert(
            source,
            Observation {
                artifact: Uuid::now_v7(),
                observed_at: plan.period.end - chrono::Duration::seconds(1),
                checked: 1,
                exceptions: 0,
                partial: false,
            },
        );
        assert!(plan.summarize(&observations, |_, _| false).is_err());
        for template in [Template::Compliance, Template::ImageInventory] {
            plan.template = template;
            let s = plan.summarize(&observations, |_, _| true).unwrap();
            assert_eq!(s.coverage, Coverage::Partial);
            crate::artifact::admit("report", 1, &serde_json::json!(s.report)).unwrap();
        }
        plan.required = BTreeSet::from([source]);
        assert_eq!(
            plan.summarize(&observations, |_, _| true).unwrap().coverage,
            Coverage::Quiet
        );
    }
    #[test]
    fn a_lost_acknowledgement_is_not_a_retry() {
        let sending = Receipt::Stored.begin(true).unwrap();
        let restored: Receipt =
            serde_json::from_str(&serde_json::to_string(&sending).unwrap()).unwrap();
        let lost = restored.reconcile(None).unwrap();
        assert_eq!(lost.begin(true), None);
        assert_eq!(lost.reconcile(Some(true)).unwrap().begin(true), None);
        assert_eq!(lost.reconcile(Some(false)).unwrap().begin(false), None);
    }
}
pub mod diagnosis;
