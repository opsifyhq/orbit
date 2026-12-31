//! An incomplete or stale Deployment observation cannot establish readiness.
//! The caller authenticates the source, namespace and UID before using counts.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Readiness {
    pub generation: u64,
    pub observed_generation: u64,
    pub desired: u32,
    pub available: u32,
}

impl Readiness {
    pub fn degraded(self) -> Option<bool> {
        (self.desired > 0 && self.generation > 0 && self.observed_generation == self.generation)
            .then_some(self.available < self.desired)
    }
}

/// Sample every five seconds. A gap of more than two ticks breaks continuity.
/// Persist alongside the intake checkpoint so another reader resumes the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Window {
    pub generation: u64,
    pub since: i64,
    pub at: i64,
    pub degraded: bool,
}

impl Window {
    pub fn sample(previous: Option<Self>, counts: Readiness, at: i64) -> Option<Self> {
        let degraded = counts.degraded()?;
        let since = previous
            .filter(|p| {
                p.contiguous(at) && p.generation == counts.generation && p.degraded == degraded
            })
            .map_or(at, |p| p.since);
        Some(Self {
            generation: counts.generation,
            since,
            at,
            degraded,
        })
    }

    pub fn contiguous(self, at: i64) -> bool {
        self.since <= self.at && self.at <= at && at.saturating_sub(self.at) <= 10
    }

    pub fn sustained(self) -> bool {
        self.degraded && self.at.saturating_sub(self.since) >= 30
    }
}

/// Immutable routing facts. The namespace and UID come from the approved version,
/// never from a lease holder or the observed workload.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    pub connection: uuid::Uuid,
    pub namespace: String,
    pub name: String,
    pub uid: String,
    pub server: String,
}

impl Target {
    pub fn from_spec(
        spec: &crate::responsibility::ResponsibilitySpec,
    ) -> Option<(uuid::Uuid, Self)> {
        use crate::{
            responsibility::Occurs,
            work_contract::{GoalSpec, SubjectRef},
        };
        let Occurs::Source { source } = spec.occurs else {
            return None;
        };
        let [SubjectRef::ClusterResource { resource: r }] = spec.subjects.as_slice() else {
            return None;
        };
        let [connection] = spec.connections.as_slice() else {
            return None;
        };
        if !matches!(spec.goal, GoalSpec::HealthInvestigation { .. })
            || r.tenant != spec.tenant
            || r.kind != "Deployment"
            || r.group != "apps"
            || source.is_nil()
            || connection.is_nil()
            || !spec.actions.iter().any(|a| {
                a.capability == "kubernetes.deployments.get"
                    && a.effect == orbit_domain::CapabilityEffect::Read
            })
            || spec.actions.iter().any(|a| a.approval_required)
        {
            return None;
        }
        Some((
            source,
            Self {
                connection: *connection,
                namespace: r.namespace.clone()?,
                name: r.name.clone(),
                uid: r.uid.clone()?,
                server: r.cluster.server.clone(),
            },
        ))
    }

    /// Check the full identity and recompute the transition independently of
    /// the reader. A replay may not carry forward a window from another duty.
    pub fn accepts(
        &self,
        batch: &crate::intake::Batch,
        previous: Option<Window>,
        now: i64,
    ) -> bool {
        use crate::intake::{Record, Scope};
        let [Record::State {
            key,
            present: true,
            attention,
            payload,
            ..
        }] = batch.records.as_slice()
        else {
            return false;
        };
        let Ok(counts) = serde_json::from_value::<Readiness>(payload["readiness"].clone()) else {
            return false;
        };
        let Ok(window) = serde_json::from_value::<Window>(payload["window"].clone()) else {
            return false;
        };
        let prior = previous.filter(|_| batch.gap.is_none());
        matches!(batch.scope, Scope::Changes)
            && batch.omitted.is_empty()
            && batch.checkpoint.is_some()
            && key == &self.uid
            && payload["uid"] == self.uid
            && payload["name"] == self.name
            && payload["namespace"] == self.namespace
            && payload["kind"] == "Deployment"
            && window.contiguous(now)
            && previous.is_none_or(|p| p.at < window.at && p.generation <= counts.generation)
            && Window::sample(prior, counts, window.at) == Some(window)
            && *attention == window.sustained()
    }
}

pub fn descriptor() -> crate::intake::SourceDescriptor {
    use crate::intake::*;
    SourceDescriptor {
        contract: INTAKE_CONTRACT_VERSION,
        kind: "kubernetes.deployment.v1".into(),
        records: RecordKind::State,
        modes: vec![IntakeMode::ScheduledRead],
        revisions: Revisions::Opaque,
        positions: true,
        redelivery: Redelivery::Never,
        acknowledgement: Acknowledgement::None,
        detects_loss: true,
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObservationLease {
    pub generation: u64,
    pub failure: Option<ReadFailure>,
}
#[derive(Debug, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum ReadFailure {
    Denied,
    Unavailable,
    Replaced,
    Incomplete,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollout_surge_is_allowed_but_old_status_and_scale_to_zero_are_inconclusive() {
        let r = Readiness {
            generation: 2,
            observed_generation: 2,
            desired: 2,
            available: 3,
        };
        assert_eq!(r.degraded(), Some(false));
        assert_eq!(Readiness { available: 1, ..r }.degraded(), Some(true));
        assert_eq!(Readiness { desired: 0, ..r }.degraded(), None);
        assert_eq!(
            Readiness {
                observed_generation: 1,
                ..r
            }
            .degraded(),
            None
        );
    }
}
