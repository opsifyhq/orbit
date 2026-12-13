//! Claiming and releasing an issue at its work source (#700, ADR 0020).
//!
//! The owner of a piece of work is recorded in PostgreSQL under
//! [`orbit_domain::work::WorkItemRef::ownership_key`]. The labels at the source are
//! the signal for people and for installations that do not share this database. These
//! rules say which labels a claim and a release name. They never name a label the
//! work source does not own, so a label a person adds at any moment stays: an adapter
//! applies a plan as additions and removals, never by writing the whole list.

/// Labels to add and to remove, by name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelChange {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl LabelChange {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    /// What is left to do given the labels the issue has now. `fold_case` is true for
    /// a provider that compares label names without regard to case (GitHub).
    pub fn outstanding(&self, current: &[String], fold_case: bool) -> Self {
        let has = |label: &String| {
            current.iter().any(|c| {
                if fold_case {
                    c.eq_ignore_ascii_case(label)
                } else {
                    c == label
                }
            })
        };
        Self {
            add: self.add.iter().filter(|l| !has(l)).cloned().collect(),
            remove: self.remove.iter().filter(|l| has(l)).cloned().collect(),
        }
    }
}

/// Claim an issue: the claim label goes on, the labels that made it eligible go off.
pub fn claim_plan(claim: &str, ready: &[String]) -> LabelChange {
    LabelChange {
        add: vec![claim.to_string()],
        remove: ready.iter().filter(|l| *l != claim).cloned().collect(),
    }
}

/// Give a claim up: only the claim label goes off. The labels that made the issue
/// eligible are not put back, so nothing picks the issue up again unasked.
pub fn release_plan(claim: &str) -> LabelChange {
    LabelChange {
        add: vec![],
        remove: vec![claim.to_string()],
    }
}

/// What to do with the claim label of an item that was cancelled before it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseCheck {
    /// The claim was confirmed and its label is on the issue: remove it.
    Remove,
    /// No claim label on the issue: nothing to give up.
    Nothing,
    /// The label stays. The reason is shown to the operator.
    Keep(&'static str),
}

/// Decide from a fresh read of the issue. `confirmed` is whether this installation
/// recorded the claim as applied. A claim label next to an unconfirmed claim may have
/// been written by another installation or organization that uses the same label, so
/// it is never removed on a guess.
pub fn check_release(confirmed: bool, has_claim_label: bool) -> ReleaseCheck {
    match (has_claim_label, confirmed) {
        (false, _) => ReleaseCheck::Nothing,
        (true, true) => ReleaseCheck::Remove,
        (true, false) => ReleaseCheck::Keep(
            "the claim was never confirmed, so the claim label on the issue may belong to another ORBIT installation or organization",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn plans_name_only_labels_the_source_owns() {
        let claim = claim_plan("claimed", &s(&["ready", "claimed"]));
        assert_eq!((claim.add, claim.remove), (s(&["claimed"]), s(&["ready"])));
        let release = release_plan("claimed");
        assert_eq!((release.add, release.remove), (s(&[]), s(&["claimed"])));
    }

    #[test]
    fn outstanding_is_what_the_issue_still_lacks() {
        let plan = claim_plan("claimed", &s(&["ready"]));
        // A label somebody added in between is neither added nor removed.
        let now = s(&["Ready", "keep-me"]);
        assert_eq!(
            plan.outstanding(&now, true),
            LabelChange {
                add: s(&["claimed"]),
                remove: s(&["ready"])
            }
        );
        // GitLab compares names exactly.
        assert_eq!(plan.outstanding(&now, false).remove, s(&[]));
        assert!(plan
            .outstanding(&s(&["claimed", "keep-me"]), true)
            .is_empty());
    }

    #[test]
    fn a_release_never_removes_a_label_on_a_guess() {
        assert_eq!(check_release(true, true), ReleaseCheck::Remove);
        assert_eq!(check_release(true, false), ReleaseCheck::Nothing);
        assert_eq!(check_release(false, false), ReleaseCheck::Nothing);
        assert!(matches!(check_release(false, true), ReleaseCheck::Keep(_)));
    }
}
