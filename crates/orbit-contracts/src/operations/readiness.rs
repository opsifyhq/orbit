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
