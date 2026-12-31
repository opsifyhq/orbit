//! An attention opening and its handling are different facts. A quiet source
//! never implies that an investigation finished.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[schema(as = IncidentPhase)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Open,
    Acknowledged,
    Investigating,
    Mitigating,
    Observing,
    Resolved,
    Reopened,
}
impl Phase {
    pub fn permits(self, next: Self) -> bool {
        use Phase::*;
        matches!(
            (self, next),
            (Open | Reopened, Acknowledged | Investigating)
                | (Acknowledged, Investigating)
                | (Investigating, Mitigating | Observing)
                | (Mitigating, Observing)
                | (Observing, Resolved | Investigating)
        )
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[schema(as = IncidentSeverity)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
    Critical,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Advance {
    pub expected_version: i64,
    pub owner: Uuid,
    pub phase: Phase,
    pub severity: Severity,
    /// Sequence of the source observation considered by this decision.
    pub observed_sequence: i64,
}

/// Only the authenticated operator may take responsibility for this transition.
#[derive(Debug, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewIncident {
    pub expected_version: i64,
    pub observed_sequence: i64,
    pub phase: Phase,
    pub severity: Severity,
}
impl ReviewIncident {
    pub fn by(self, operator: Uuid) -> Advance {
        Advance {
            owner: operator,
            expected_version: self.expected_version,
            observed_sequence: self.observed_sequence,
            phase: self.phase,
            severity: self.severity,
        }
    }
}

/// Default traversal remains stable by identity. Operator review sorts by
/// the most recent transition, with the incident ID breaking timestamp ties.
pub enum IncidentPage {
    After(Option<Uuid>),
    Recent(Option<(chrono::DateTime<chrono::Utc>, Uuid)>),
}

/// History is ordered by version even if the wall clock changes.
pub enum HistoryPage {
    After(i64),
    Recent(Option<i64>),
}
