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
