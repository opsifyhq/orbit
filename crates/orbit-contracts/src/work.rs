//! Work: one unit that has to be done, whatever started it (#739, ADR 0026).
//!
//! A manual request, a time a schedule or a responsibility came due, a queue item
//! and an occurrence from a source all become the same record. This module says two
//! things about it and touches no storage:
//!
//! - **what makes two admissions the same work** ([`WorkKey`]): the tenant, the
//!   source, the resource and the occurrence. Not the goal, not who acts and not the
//!   version of a responsibility, so an edit does not make an occurrence new work;
//! - **which state follows which** ([`step`]): every legal transition is in that one
//!   function, and everything else is refused.
//!
//! Work is not an attempt. One piece of work can take several attempts, and an
//! attempt can have child executions; the work stays one record with one owner.
//!
//! This build starts attempts for the contracts `work_contract::Support::of_this_build`
//! names. It closes other work with `work_contract::NOT_RUN`.

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::work_contract::{SourceRef, SubjectRef};

pub const WORK_LEDGER_VERSION: u8 = 1;

/// The longest key a manual request may give.
pub const MAX_REQUEST_KEY: usize = 200;

/// What makes two admissions the same work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkKey {
    pub tenant: Uuid,
    /// What started it, without the occurrence: `cadence:<responsibility>`,
    /// `schedule:<trigger>`, `event:<source>`, `queue:<item>`, `manual:<user>`.
    pub source: String,
    /// What it is about (`SubjectRef::resource_digest`): a rename is the same
    /// resource.
    pub resource: String,
    /// Which time, delivery or request this is, within the source.
    pub occurrence: String,
    /// Whether the source allows one open piece of work for a resource at a time.
    /// True for an event source that reports on a resource: while work for the
    /// resource is open, a later occurrence opens nothing (ADR 0022).
    pub one_open_per_resource: bool,
}

/// Why no key can be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRefusal {
    /// A manual request names its own key, so that asking twice is asking once.
    RequestKeyMissing,
    /// Only a manual request names a key; every other source has its occurrence.
    RequestKeyUnexpected,
    RequestKeyInvalid,
    OccurrenceInvalid,
}

impl std::fmt::Display for KeyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RequestKeyMissing => "a manual request needs a key of its own",
            Self::RequestKeyUnexpected => "only a manual request names a key",
            Self::RequestKeyInvalid => {
                "a request key is 1 to 200 characters without spaces or control characters"
            }
            Self::OccurrenceInvalid => "the occurrence of a schedule is a time (RFC 3339)",
        })
    }
}

impl WorkKey {
    /// The key of work that `source` started about `subject`. `request` is the key a
    /// manual request gives, and nothing else gives one.
    pub fn of(
        tenant: Uuid,
        source: &SourceRef,
        subject: &SubjectRef,
        request: Option<&str>,
    ) -> Result<Self, KeyRefusal> {
        let manual = matches!(source, SourceRef::Manual { .. });
        match (manual, request) {
            (true, None) => return Err(KeyRefusal::RequestKeyMissing),
            (false, Some(_)) => return Err(KeyRefusal::RequestKeyUnexpected),
            _ => {}
        }
        // One instant is one occurrence, however its time zone was written.
        let instant = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .map(|at| {
                    at.with_timezone(&Utc)
                        .to_rfc3339_opts(SecondsFormat::Micros, true)
                })
                .map_err(|_| KeyRefusal::OccurrenceInvalid)
        };
        let (source_key, occurrence) = match source {
            SourceRef::Manual { requested_by } => {
                let key = request.unwrap_or_default();
                if key.is_empty()
                    || key.len() > MAX_REQUEST_KEY
                    || key.chars().any(|c| c.is_control() || c.is_whitespace())
                {
                    return Err(KeyRefusal::RequestKeyInvalid);
                }
                (format!("manual:{requested_by}"), key.to_owned())
            }
            SourceRef::Schedule {
                trigger,
                occurrence,
            } => (format!("schedule:{trigger}"), instant(occurrence)?),
            SourceRef::Cadence {
                responsibility,
                occurrence,
            } => (format!("cadence:{responsibility}"), instant(occurrence)?),
            SourceRef::Queue { item, external_key } => {
                (format!("queue:{item}"), external_key.clone())
            }
            SourceRef::Event { source, occurrence } => {
                (format!("event:{source}"), occurrence.clone())
            }
        };
        Ok(Self {
            tenant,
            source: source_key,
            resource: subject.resource_digest(tenant),
            occurrence,
            one_open_per_resource: matches!(source, SourceRef::Event { .. })
                && !matches!(subject, SubjectRef::None {}),
        })
    }
}

/// Where a piece of work stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkState {
    /// Admitted; nobody owns it yet.
    Queued,
    /// Cannot be claimed for a stated reason that a later check can lift.
    Blocked,
    /// One owner holds it and an attempt is in flight.
    Active,
    /// Nothing is in flight; it goes on at a time or on an answer.
    Waiting,
    /// Over, with an [`Outcome`].
    Settled,
    /// An attempt ended and nobody knows whether it changed anything outside. No
    /// attempt starts until that is known.
    Uncertain,
}

impl WorkState {
    pub const ALL: [Self; 6] = [
        Self::Queued,
        Self::Blocked,
        Self::Active,
        Self::Waiting,
        Self::Settled,
        Self::Uncertain,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Blocked => "blocked",
            Self::Active => "active",
            Self::Waiting => "waiting",
            Self::Settled => "settled",
            Self::Uncertain => "uncertain",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }
}

/// How settled work ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Failed,
    Cancelled,
    /// Never started: admission or dispatch refused it, with a reason.
    Refused,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Refused => "refused",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Completed,
            Self::Failed,
            Self::Cancelled,
            Self::Refused,
        ]
        .into_iter()
        .find(|outcome| outcome.as_str() == text)
    }
}

/// How an attempt ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptEnd {
    Succeeded,
    /// It failed and changed nothing that is in doubt.
    Failed {
        retryable: bool,
    },
    /// It was stopped and changed nothing that is in doubt.
    Stopped,
    /// It ended and what it changed outside is not known.
    EffectUnknown,
}

/// What reconciling uncertain work found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Found {
    /// The effect is there, and the work is done.
    Done,
    /// The effect is there, and the work failed.
    Failed,
    /// Nothing was changed: verified, not assumed.
    Nothing,
}

/// Everything that can happen to work after it was admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Block,
    Unblock,
    /// An owner takes it and an attempt starts.
    Claim,
    AttemptEnded(AttemptEnd),
    /// The owner puts it down until a time or an answer.
    Wait,
    /// The time came or the answer arrived.
    Due,
    /// The owner's lease ran out. `started` is whether its attempt had started.
    LeaseLost {
        started: bool,
    },
    /// `parked` is whether the work was last put down by an attempt that had
    /// already started something: nobody is working on it, and what that attempt
    /// changed outside is not settled.
    Cancel {
        parked: bool,
    },
    /// The owner gives it to another owner.
    Handoff,
    Reconciled(Found),
    /// A person asks for settled work to be tried again.
    Reopen,
}

impl Event {
    pub fn name(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Unblock => "unblock",
            Self::Claim => "claim",
            Self::AttemptEnded(_) => "attempt_ended",
            Self::Wait => "wait",
            Self::Due => "due",
            Self::LeaseLost { .. } => "lease_lost",
            Self::Cancel { .. } => "cancel",
            Self::Handoff => "handoff",
            Self::Reconciled(_) => "reconciled",
            Self::Reopen => "reopen",
        }
    }
}

/// What [`step`] needs to know of a piece of work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub state: WorkState,
    pub outcome: Option<Outcome>,
    /// Attempts started so far.
    pub attempts: u32,
    pub max_attempts: u32,
    pub cancel_requested: bool,
}

/// What follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Next {
    pub state: WorkState,
    pub outcome: Option<Outcome>,
    pub attempts: u32,
    pub cancel_requested: bool,
    /// Whether the fence moves: whoever held the work before can write nothing more.
    pub fence: bool,
}

/// An event that is not legal where the work stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused {
    pub state: WorkState,
    pub event: &'static str,
    pub reason: &'static str,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is not possible while the work is {}: {}",
            self.event,
            self.state.as_str(),
            self.reason
        )
    }
}

/// The one place that says which state follows which.
///
/// Rules that are easy to get wrong, and are decided here:
///
/// - **Uncertain is left only by reconciling.** A cancel is recorded and the work
///   stays uncertain; an attempt whose effect is unknown never settles as cancelled.
/// - **Cancelling active work does not end it.** The request is recorded, and the
///   work settles when its attempt ends: completed if it succeeded all the same,
///   cancelled if it stopped or failed, uncertain if nobody knows.
/// - **Cancelling parked work with an attempt behind it that had started
///   something makes it uncertain**, not cancelled. Work nobody ever started
///   anything for is cancelled at once.
/// - **An attempt stopped without a cancel** returns the work to the queue.
/// - **A lease lost before the attempt started** returns the work to the queue and
///   gives the attempt back. Lost after it started, the effect is unknown.
/// - **Putting work down is not a failed attempt.** The attempt is given back, so
///   work that waited for an answer can always be taken up again. Work that was
///   cancelled is not put down: it settles as cancelled.
/// - **Queued work can always be claimed.** No sequence of events leaves work in
///   the queue cancelled or without an attempt left (tested over every sequence).
/// - **Every change of owner moves the fence**: claim, handoff, lease lost.
/// - **Settled is final**, except that a person may reopen work that failed or was
///   cancelled.
pub fn step(at: &Position, event: Event) -> Result<Next, Refused> {
    use WorkState::*;
    let refuse = |reason: &'static str| Refused {
        state: at.state,
        event: event.name(),
        reason,
    };
    let stay = Next {
        state: at.state,
        outcome: at.outcome,
        attempts: at.attempts,
        cancel_requested: at.cancel_requested,
        fence: false,
    };
    let settle = |outcome: Outcome, fence: bool| Next {
        state: Settled,
        outcome: Some(outcome),
        fence,
        ..stay
    };
    let to = |state: WorkState, fence: bool| Next {
        state,
        fence,
        ..stay
    };
    let left = at.attempts < at.max_attempts;
    Ok(match (at.state, event) {
        (Queued, Event::Block) => to(Blocked, false),
        (Blocked, Event::Unblock) => to(Queued, false),

        (Queued, Event::Claim) if at.cancel_requested => {
            return Err(refuse("it was cancelled"));
        }
        (Queued, Event::Claim) if !left => return Err(refuse("no attempt is left")),
        (Queued, Event::Claim) => Next {
            state: Active,
            attempts: at.attempts + 1,
            fence: true,
            ..stay
        },

        (Active, Event::AttemptEnded(end)) => match end {
            AttemptEnd::EffectUnknown => to(Uncertain, true),
            AttemptEnd::Succeeded => settle(Outcome::Completed, true),
            AttemptEnd::Stopped if at.cancel_requested => settle(Outcome::Cancelled, true),
            // Stopped without anybody cancelling the work, as when a worker drains:
            // back in the queue, and the attempt is given back.
            AttemptEnd::Stopped => Next {
                state: Queued,
                attempts: at.attempts.saturating_sub(1),
                fence: true,
                ..stay
            },
            AttemptEnd::Failed { .. } if at.cancel_requested => settle(Outcome::Cancelled, true),
            AttemptEnd::Failed { retryable: true } if left => to(Waiting, true),
            AttemptEnd::Failed { .. } => settle(Outcome::Failed, true),
        },
        (Active, Event::Wait) if at.cancel_requested => settle(Outcome::Cancelled, true),
        (Active, Event::Wait) => Next {
            state: Waiting,
            attempts: at.attempts.saturating_sub(1),
            fence: true,
            ..stay
        },
        (Active, Event::Handoff) => to(Active, true),
        (Active, Event::LeaseLost { started: true }) => to(Uncertain, true),
        (Active, Event::LeaseLost { started: false }) if at.cancel_requested => {
            settle(Outcome::Cancelled, true)
        }
        (Active, Event::LeaseLost { started: false }) => Next {
            state: Queued,
            attempts: at.attempts.saturating_sub(1),
            fence: true,
            ..stay
        },

        (Waiting, Event::Due) => to(Queued, false),

        // Parked by an attempt that had started something: a cancel does not make
        // what it changed go away. Somebody has to look.
        (Queued | Blocked | Waiting, Event::Cancel { parked: true }) => Next {
            state: Uncertain,
            cancel_requested: true,
            ..stay
        },
        (Queued | Blocked | Waiting, Event::Cancel { parked: false }) => {
            settle(Outcome::Cancelled, false)
        }
        (Active | Uncertain, Event::Cancel { .. }) => Next {
            cancel_requested: true,
            ..stay
        },

        (Uncertain, Event::Reconciled(found)) => match found {
            Found::Done => settle(Outcome::Completed, false),
            Found::Failed => settle(Outcome::Failed, false),
            Found::Nothing if at.cancel_requested => settle(Outcome::Cancelled, false),
            Found::Nothing if left => to(Queued, false),
            Found::Nothing => settle(Outcome::Failed, false),
        },

        (Settled, Event::Reopen) => match at.outcome {
            Some(Outcome::Failed | Outcome::Cancelled) => Next {
                state: Queued,
                outcome: None,
                attempts: 0,
                cancel_requested: false,
                fence: false,
            },
            _ => return Err(refuse("only failed or cancelled work is tried again")),
        },

        (Settled, _) => return Err(refuse("settled work is final")),
        (Uncertain, _) => return Err(refuse("what the last attempt changed is not known yet")),
        (_, Event::Claim) => return Err(refuse("only queued work is claimed")),
        (_, Event::AttemptEnded(_) | Event::Wait | Event::Handoff | Event::LeaseLost { .. }) => {
            return Err(refuse("nobody holds it"))
        }
        (_, Event::Block) => return Err(refuse("only queued work is blocked")),
        (_, Event::Unblock) => return Err(refuse("it is not blocked")),
        (_, Event::Due) => return Err(refuse("it is not waiting")),
        (_, Event::Reconciled(_)) => return Err(refuse("it is not uncertain")),
        (_, Event::Reopen) => return Err(refuse("it is not settled")),
    })
}

/// How admission leaves new work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    Queued,
    /// Admitted and closed in one step, with the reason nothing will be attempted.
    /// Recorded, so that asking again is a duplicate and not a second refusal.
    Refused,
}

impl Admit {
    pub fn position(self, max_attempts: u32) -> Position {
        let (state, outcome) = match self {
            Self::Queued => (WorkState::Queued, None),
            Self::Refused => (WorkState::Settled, Some(Outcome::Refused)),
        };
        Position {
            state,
            outcome,
            attempts: 0,
            max_attempts,
            cancel_requested: false,
        }
    }
}

/// Where an item of a team's queue stands, as the queue decided it. The queue runs
/// its items itself (ADR 0026, "Work a team's queue runs"); the ledger keeps a
/// record of each beside it and copies these decisions. It derives none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueStanding {
    /// Waiting for the queue to start it.
    Pending,
    /// Claimed by the queue; `QueueView::run` is its run once one exists.
    Running,
    Succeeded,
    Failed,
    Cancelled,
    /// The queue holds the item because its last attempt wrote outside and that is
    /// not resolved. Whatever its status, nothing starts until it is.
    Held,
    /// The item no longer exists.
    Gone,
}

/// A queue item as the ledger's record follows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueView {
    pub standing: QueueStanding,
    /// The team run of the item's current or last attempt.
    pub run: Option<Uuid>,
}

/// The attempt in flight on the ledger's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenAttempt {
    /// The team run it points at; `None` until the queue attached one.
    pub run: Option<Uuid>,
}

/// The next thing to write so that the record says what the queue says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueMove {
    Event(Event),
    /// Point the attempt in flight at the run the queue started.
    Start(Uuid),
    /// The record is final and says something else than the queue. Nothing is
    /// written: completed and refused work is never opened again.
    Diverged,
}

/// One move toward the queue's standing, or `None` when the record is in step.
/// Every move is an event [`step`] allows where the record stands, so the record
/// of queue-run work has the same explicit transitions as any other.
///
/// The record of queue-run work never rests `queued` or `waiting`: nothing but the
/// queue may start it. A pending item rests `blocked`, a running one `active`, a
/// held one `uncertain`, an ended one `settled`.
pub fn queue_move(
    at: &Position,
    attempt: Option<OpenAttempt>,
    queue: QueueView,
) -> Option<QueueMove> {
    use QueueStanding as Q;
    use WorkState::*;
    let event = |event: Event| Some(QueueMove::Event(event));
    let failed = Event::AttemptEnded(AttemptEnd::Failed { retryable: false });
    match at.state {
        Settled => {
            let same = matches!(
                (queue.standing, at.outcome),
                (Q::Gone, _)
                    | (Q::Succeeded, Some(Outcome::Completed))
                    | (Q::Failed, Some(Outcome::Failed))
                    | (Q::Cancelled, Some(Outcome::Cancelled))
            );
            match at.outcome {
                _ if same => None,
                Some(Outcome::Failed | Outcome::Cancelled) => event(Event::Reopen),
                _ => Some(QueueMove::Diverged),
            }
        }
        Uncertain => match queue.standing {
            // A record whose item is gone keeps what it last knew: nobody verified
            // what the attempt changed.
            Q::Held | Q::Gone => None,
            Q::Succeeded => event(Event::Reconciled(Found::Done)),
            Q::Failed => event(Event::Reconciled(Found::Failed)),
            Q::Cancelled if !at.cancel_requested => event(Event::Cancel { parked: false }),
            Q::Cancelled | Q::Pending | Q::Running => event(Event::Reconciled(Found::Nothing)),
        },
        Blocked => match queue.standing {
            Q::Pending => None,
            Q::Cancelled | Q::Gone => event(Event::Cancel { parked: false }),
            _ => event(Event::Unblock),
        },
        Waiting => match queue.standing {
            Q::Cancelled | Q::Gone => event(Event::Cancel { parked: false }),
            _ => event(Event::Due),
        },
        Queued => match queue.standing {
            Q::Pending => event(Event::Block),
            Q::Cancelled | Q::Gone => event(Event::Cancel { parked: false }),
            _ => event(Event::Claim),
        },
        Active => {
            let on = attempt.and_then(|attempt| attempt.run);
            // The attempt in flight is of a run the queue has left behind.
            if on.is_some() && queue.run.is_some() && on != queue.run {
                return event(failed);
            }
            let start = match (on, queue.run) {
                (None, Some(run)) => Some(QueueMove::Start(run)),
                _ => None,
            };
            match queue.standing {
                Q::Running => start,
                Q::Succeeded => start.or(event(Event::AttemptEnded(AttemptEnd::Succeeded))),
                Q::Held => start.or(event(Event::AttemptEnded(AttemptEnd::EffectUnknown))),
                Q::Failed => start.or(event(failed)),
                // The queue put it back without a hold: nothing is in doubt.
                Q::Pending if on.is_some() => event(failed),
                Q::Pending => event(Event::AttemptEnded(AttemptEnd::Stopped)),
                Q::Cancelled | Q::Gone if !at.cancel_requested => {
                    event(Event::Cancel { parked: false })
                }
                Q::Cancelled | Q::Gone => event(Event::AttemptEnded(AttemptEnd::Stopped)),
            }
        }
    }
}

/// The most attempts the record of queue-run work counts before it is opened
/// again. The queue has its own count and decides; this only has to leave room.
pub const QUEUE_WORK_ATTEMPTS: u32 = 10;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work_contract::{ClusterRef, ClusterResourceRef};
    use WorkState::*;

    fn at(state: WorkState) -> Position {
        Position {
            state,
            outcome: (state == Settled).then_some(Outcome::Failed),
            attempts: 1,
            max_attempts: 3,
            cancel_requested: false,
        }
    }

    fn events() -> Vec<Event> {
        let mut all = vec![
            Event::Block,
            Event::Unblock,
            Event::Claim,
            Event::Wait,
            Event::Due,
            Event::Cancel { parked: false },
            Event::Cancel { parked: true },
            Event::Handoff,
            Event::Reopen,
            Event::LeaseLost { started: true },
            Event::LeaseLost { started: false },
        ];
        for end in [
            AttemptEnd::Succeeded,
            AttemptEnd::Failed { retryable: true },
            AttemptEnd::Failed { retryable: false },
            AttemptEnd::Stopped,
            AttemptEnd::EffectUnknown,
        ] {
            all.push(Event::AttemptEnded(end));
        }
        for found in [Found::Done, Found::Failed, Found::Nothing] {
            all.push(Event::Reconciled(found));
        }
        all
    }

    /// Every position work can reach from admission, for one to three attempts.
    fn reachable() -> Vec<Position> {
        let mut seen = Vec::new();
        let mut todo: Vec<Position> = (1..=3).map(|max| Admit::Queued.position(max)).collect();
        while let Some(position) = todo.pop() {
            if seen.contains(&position) {
                continue;
            }
            seen.push(position);
            for event in events() {
                if let Ok(next) = step(&position, event) {
                    todo.push(Position {
                        state: next.state,
                        outcome: next.outcome,
                        attempts: next.attempts,
                        cancel_requested: next.cancel_requested,
                        max_attempts: position.max_attempts,
                    });
                }
            }
        }
        seen
    }

    /// Every transition there is, written out, over every position work can reach:
    /// cancelled or not, with attempts left or not. A change to `step` that adds or
    /// removes one fails here and has to be written down.
    #[test]
    fn the_legal_transitions_are_exactly_these() {
        let mut legal = Vec::new();
        for position in reachable() {
            for event in events() {
                if let Ok(next) = step(&position, event) {
                    legal.push((position.state, event.name(), next.state));
                }
            }
        }
        legal.sort();
        legal.dedup();
        let mut expected = vec![
            (Queued, "block", Blocked),
            (Queued, "claim", Active),
            (Queued, "cancel", Settled),
            // Parked by an attempt that had started something.
            (Queued, "cancel", Uncertain),
            (Blocked, "unblock", Queued),
            (Blocked, "cancel", Settled),
            (Blocked, "cancel", Uncertain),
            // Stopped without a cancel: tried again.
            (Active, "attempt_ended", Queued),
            (Active, "attempt_ended", Settled),
            (Active, "attempt_ended", Waiting),
            (Active, "attempt_ended", Uncertain),
            (Active, "wait", Waiting),
            // Cancelled work is not put down.
            (Active, "wait", Settled),
            (Active, "handoff", Active),
            (Active, "lease_lost", Queued),
            // Cancelled, and its holder went away before starting anything.
            (Active, "lease_lost", Settled),
            (Active, "lease_lost", Uncertain),
            (Active, "cancel", Active),
            (Waiting, "due", Queued),
            (Waiting, "cancel", Settled),
            (Waiting, "cancel", Uncertain),
            (Settled, "reopen", Queued),
            (Uncertain, "cancel", Uncertain),
            (Uncertain, "reconciled", Settled),
            (Uncertain, "reconciled", Queued),
        ];
        expected.sort();
        assert_eq!(legal, expected);
    }

    /// Whatever happened before, work in the queue can be claimed, and work that
    /// waits or is blocked can get there: nothing is stranded where no event but a
    /// person's cancel moves it.
    #[test]
    fn no_sequence_of_events_strands_work() {
        let positions = reachable();
        assert!(positions.len() > 20, "{}", positions.len());
        for position in &positions {
            assert!(position.attempts <= position.max_attempts, "{position:?}");
            match position.state {
                Queued => assert!(step(position, Event::Claim).is_ok(), "{position:?}"),
                Blocked | Waiting => {
                    assert!(!position.cancel_requested, "{position:?}");
                    assert!(position.attempts < position.max_attempts, "{position:?}");
                }
                Settled => assert!(position.outcome.is_some(), "{position:?}"),
                Active => assert!(position.attempts >= 1, "{position:?}"),
                // Also with no attempt counted: put down, then cancelled.
                Uncertain => assert!(
                    step(position, Event::Reconciled(Found::Nothing)).is_ok(),
                    "{position:?}"
                ),
            }
            assert_eq!(position.outcome.is_some(), position.state == Settled);
        }
    }

    #[test]
    fn uncertain_is_left_only_by_reconciling_and_a_cancel_does_not_hide_it() {
        // An attempt that ends with its effect unknown is uncertain, cancelled or not.
        for cancel_requested in [false, true] {
            let active = Position {
                cancel_requested,
                ..at(Active)
            };
            for event in [
                Event::AttemptEnded(AttemptEnd::EffectUnknown),
                Event::LeaseLost { started: true },
            ] {
                let next = step(&active, event).unwrap();
                assert_eq!((next.state, next.outcome), (Uncertain, None));
                assert!(next.fence);
            }
        }
        // A cancel of uncertain work is recorded, and the work stays where it is.
        let cancelled = step(&at(Uncertain), Event::Cancel { parked: false }).unwrap();
        assert_eq!(cancelled.state, Uncertain);
        assert!(cancelled.cancel_requested);
        // Nothing but a finding moves it.
        for event in events() {
            let moved = step(&at(Uncertain), event);
            match event {
                Event::Reconciled(_) | Event::Cancel { .. } => assert!(moved.is_ok()),
                _ => assert!(moved.is_err(), "{event:?}"),
            }
        }
        // Nothing was changed: tried again, unless it was cancelled or nothing is left.
        let nothing = Event::Reconciled(Found::Nothing);
        assert_eq!(step(&at(Uncertain), nothing).unwrap().state, Queued);
        let cancelled = Position {
            cancel_requested: true,
            ..at(Uncertain)
        };
        assert_eq!(
            step(&cancelled, nothing).unwrap().outcome,
            Some(Outcome::Cancelled)
        );
        let spent = Position {
            attempts: 3,
            ..at(Uncertain)
        };
        assert_eq!(
            step(&spent, nothing).unwrap().outcome,
            Some(Outcome::Failed)
        );
        assert_eq!(
            step(&at(Uncertain), Event::Reconciled(Found::Done))
                .unwrap()
                .outcome,
            Some(Outcome::Completed)
        );
    }

    #[test]
    fn cancelling_active_work_waits_for_its_attempt() {
        let requested = step(&at(Active), Event::Cancel { parked: false }).unwrap();
        assert_eq!(requested.state, Active);
        assert!(requested.cancel_requested && !requested.fence);
        let active = Position {
            cancel_requested: true,
            ..at(Active)
        };
        let ended = |end| step(&active, Event::AttemptEnded(end)).unwrap();
        // It succeeded all the same: that is what happened.
        assert_eq!(
            ended(AttemptEnd::Succeeded).outcome,
            Some(Outcome::Completed)
        );
        assert_eq!(ended(AttemptEnd::Stopped).outcome, Some(Outcome::Cancelled));
        // Stopped without a cancel, as when a worker drains: tried again, and the
        // attempt is given back.
        let drained = step(&at(Active), Event::AttemptEnded(AttemptEnd::Stopped)).unwrap();
        assert_eq!(
            (drained.state, drained.attempts, drained.fence),
            (Queued, 0, true)
        );
        // Parked work with an attempt behind it that had started something: a cancel
        // makes it uncertain, and only a finding that nothing was changed cancels it.
        for state in [Queued, Blocked, Waiting] {
            let parked = step(&at(state), Event::Cancel { parked: true }).unwrap();
            assert_eq!((parked.state, parked.outcome), (Uncertain, None));
            assert!(parked.cancel_requested);
            let clean = step(&at(state), Event::Cancel { parked: false }).unwrap();
            assert_eq!(clean.outcome, Some(Outcome::Cancelled));
        }
        // A failure that would be retried is not: the work was cancelled.
        assert_eq!(
            ended(AttemptEnd::Failed { retryable: true }).outcome,
            Some(Outcome::Cancelled)
        );
        // Never claimed again once cancelled.
        let lost = step(&active, Event::LeaseLost { started: false }).unwrap();
        assert_eq!(lost.outcome, Some(Outcome::Cancelled));
        // Nor put down to be taken up later.
        assert_eq!(
            step(&active, Event::Wait).unwrap().outcome,
            Some(Outcome::Cancelled)
        );
        // Putting work down is not a failed attempt: it is given back, also when it
        // was the last one.
        let last = Position {
            attempts: 3,
            ..at(Active)
        };
        let put_down = step(&last, Event::Wait).unwrap();
        assert_eq!((put_down.state, put_down.attempts), (Waiting, 2));
    }

    #[test]
    fn attempts_are_counted_and_every_change_of_owner_moves_the_fence() {
        let mut position = Admit::Queued.position(2);
        let apply = |position: &mut Position, event| {
            let next = step(position, event).unwrap();
            *position = Position {
                state: next.state,
                outcome: next.outcome,
                attempts: next.attempts,
                cancel_requested: next.cancel_requested,
                max_attempts: position.max_attempts,
            };
            next
        };
        assert!(apply(&mut position, Event::Claim).fence);
        assert_eq!(position.attempts, 1);
        // Lost before it started: back in the queue, and the attempt is given back.
        assert!(apply(&mut position, Event::LeaseLost { started: false }).fence);
        assert_eq!((position.state, position.attempts), (Queued, 0));
        apply(&mut position, Event::Claim);
        assert!(apply(&mut position, Event::Handoff).fence);
        let retry = Event::AttemptEnded(AttemptEnd::Failed { retryable: true });
        assert_eq!(apply(&mut position, retry).state, Waiting);
        assert!(!apply(&mut position, Event::Due).fence);
        apply(&mut position, Event::Claim);
        assert_eq!(position.attempts, 2);
        // The last attempt: a failure that could be retried settles as failed.
        assert_eq!(apply(&mut position, retry).outcome, Some(Outcome::Failed));
        // Settled is final, until a person reopens it with its attempts again.
        for event in events() {
            if event != Event::Reopen {
                assert!(step(&position, event).is_err(), "{event:?}");
            }
        }
        let reopened = apply(&mut position, Event::Reopen);
        assert_eq!(
            (reopened.state, reopened.attempts, reopened.outcome),
            (Queued, 0, None)
        );
        // Completed and refused work is not tried again.
        for outcome in [Outcome::Completed, Outcome::Refused] {
            let done = Position {
                outcome: Some(outcome),
                ..at(Settled)
            };
            assert!(step(&done, Event::Reopen).is_err());
        }
        assert_eq!(
            Admit::Refused.position(3),
            Position {
                state: Settled,
                outcome: Some(Outcome::Refused),
                attempts: 0,
                max_attempts: 3,
                cancel_requested: false
            }
        );
        // No attempt left, or cancelled while queued: not claimed.
        let spent = Position {
            attempts: 3,
            ..at(Queued)
        };
        assert!(step(&spent, Event::Claim).is_err());
    }

    fn pod(name: &str, uid: Option<&str>) -> SubjectRef {
        let tenant = Uuid::from_u128(7);
        SubjectRef::ClusterResource {
            resource: ClusterResourceRef {
                tenant,
                cluster: ClusterRef {
                    server: "https://k8s.example:6443".into(),
                    uid: Some("c1".into()),
                },
                namespace: Some("shop".into()),
                group: String::new(),
                kind: "Pod".into(),
                name: name.into(),
                uid: uid.map(str::to_owned),
            },
        }
    }

    #[test]
    fn a_key_is_the_tenant_the_source_the_resource_and_the_occurrence() {
        let tenant = Uuid::from_u128(7);
        let duty = Uuid::from_u128(21);
        let cadence = |occurrence: &str| SourceRef::Cadence {
            responsibility: duty,
            occurrence: occurrence.into(),
        };
        let none = SubjectRef::None {};
        let key = WorkKey::of(tenant, &cadence("2026-12-14T06:00:00Z"), &none, None).unwrap();
        assert_eq!(key.source, format!("cadence:{duty}"));
        assert_eq!(key.occurrence, "2026-12-14T06:00:00.000000Z");
        assert!(!key.one_open_per_resource);
        // The same instant, written in another zone, is the same occurrence.
        let zoned = WorkKey::of(tenant, &cadence("2026-12-14T07:00:00+01:00"), &none, None);
        assert_eq!(zoned.unwrap(), key);
        // Another time, another tenant, another resource: other work.
        let later = WorkKey::of(tenant, &cadence("2026-12-14T07:00:00Z"), &none, None).unwrap();
        assert_ne!(later, key);
        let other = WorkKey::of(
            Uuid::from_u128(8),
            &cadence("2026-12-14T06:00:00Z"),
            &none,
            None,
        );
        assert_ne!(other.unwrap().resource, key.resource);
        assert_eq!(
            WorkKey::of(tenant, &cadence("at six"), &none, None),
            Err(KeyRefusal::OccurrenceInvalid)
        );
        assert_eq!(
            WorkKey::of(tenant, &cadence("2026-12-14T06:00:00Z"), &none, Some("k")),
            Err(KeyRefusal::RequestKeyUnexpected)
        );

        // A manual request names its key; the same key from the same person is the
        // same work.
        let manual = SourceRef::Manual {
            requested_by: Uuid::from_u128(3),
        };
        assert_eq!(
            WorkKey::of(tenant, &manual, &none, None),
            Err(KeyRefusal::RequestKeyMissing)
        );
        for bad in ["", "two words", &"k".repeat(MAX_REQUEST_KEY + 1)] {
            assert_eq!(
                WorkKey::of(tenant, &manual, &none, Some(bad)),
                Err(KeyRefusal::RequestKeyInvalid)
            );
        }
        let asked = WorkKey::of(tenant, &manual, &none, Some("report-2026-50")).unwrap();
        assert_eq!(asked.occurrence, "report-2026-50");
        let somebody_else = SourceRef::Manual {
            requested_by: Uuid::from_u128(4),
        };
        assert_ne!(
            WorkKey::of(tenant, &somebody_else, &none, Some("report-2026-50")).unwrap(),
            asked
        );

        // An event source that reports on a resource opens one piece of work for it
        // at a time. A renamed object with the same uid is the same resource.
        let source = Uuid::from_u128(40);
        let event = |occurrence: &str| SourceRef::Event {
            source,
            occurrence: occurrence.into(),
        };
        let first = WorkKey::of(tenant, &event("rv-10"), &pod("cart-1", Some("u1")), None).unwrap();
        let second =
            WorkKey::of(tenant, &event("rv-11"), &pod("cart-2", Some("u1")), None).unwrap();
        assert!(first.one_open_per_resource);
        assert_eq!(first.resource, second.resource);
        assert_ne!(first.occurrence, second.occurrence);
        let another = WorkKey::of(tenant, &event("rv-10"), &pod("cart-1", Some("u2")), None);
        assert_ne!(another.unwrap().resource, first.resource);
        // An event about nothing in particular is keyed by its occurrence alone.
        assert!(
            !WorkKey::of(tenant, &event("d-1"), &none, None)
                .unwrap()
                .one_open_per_resource
        );
    }

    /// The record of queue-run work reaches what the queue says from wherever it
    /// stands, in a bounded number of legal moves, and rests only where nothing but
    /// the queue can start it.
    #[test]
    fn the_record_of_queue_work_reaches_the_queues_standing_from_anywhere() {
        use QueueStanding as Q;
        let run_a = Uuid::from_u128(1);
        let run_b = Uuid::from_u128(2);
        let standings = [
            Q::Pending,
            Q::Running,
            Q::Succeeded,
            Q::Failed,
            Q::Cancelled,
            Q::Held,
            Q::Gone,
        ];
        let outcomes = [
            Outcome::Completed,
            Outcome::Failed,
            Outcome::Cancelled,
            Outcome::Refused,
        ];
        let mut starts: Vec<(Position, Option<OpenAttempt>)> = Vec::new();
        for attempts in [0, 1, QUEUE_WORK_ATTEMPTS - 1] {
            for cancel_requested in [false, true] {
                let at = |state| Position {
                    state,
                    outcome: None,
                    attempts,
                    max_attempts: QUEUE_WORK_ATTEMPTS,
                    cancel_requested,
                };
                if !cancel_requested {
                    starts.push((at(Queued), None));
                    starts.push((at(Blocked), None));
                    starts.push((at(Waiting), None));
                }
                starts.push((at(Uncertain), None));
                if attempts > 0 {
                    for run in [None, Some(run_a)] {
                        starts.push((at(Active), Some(OpenAttempt { run })));
                    }
                }
                for outcome in outcomes {
                    starts.push((
                        Position {
                            outcome: Some(outcome),
                            ..at(Settled)
                        },
                        None,
                    ));
                }
            }
        }
        let mut checked = 0;
        for (start, attempt) in &starts {
            for standing in standings {
                for run in [None, Some(run_a), Some(run_b)] {
                    let queue = QueueView { standing, run };
                    let (mut at, mut attempt) = (*start, *attempt);
                    let mut moves = 0;
                    let mut diverged = false;
                    while let Some(next) = queue_move(&at, attempt, queue) {
                        moves += 1;
                        assert!(moves <= 8, "{start:?} toward {queue:?} does not settle");
                        match next {
                            QueueMove::Diverged => {
                                diverged = true;
                                break;
                            }
                            QueueMove::Start(run) => {
                                assert_eq!(at.state, Active);
                                attempt = Some(OpenAttempt { run: Some(run) });
                            }
                            QueueMove::Event(event) => {
                                let next = step(&at, event).unwrap_or_else(|refused| {
                                    panic!("{start:?} toward {queue:?}: {refused}")
                                });
                                attempt = match (event, next.state) {
                                    (Event::Claim, _) => Some(OpenAttempt { run: None }),
                                    (_, Active) => attempt,
                                    _ => None,
                                };
                                at = Position {
                                    state: next.state,
                                    outcome: next.outcome,
                                    attempts: next.attempts,
                                    cancel_requested: next.cancel_requested,
                                    ..at
                                };
                            }
                        }
                    }
                    checked += 1;
                    // Final work that says something else is left alone, and only it.
                    if diverged {
                        assert_eq!(at, *start);
                        assert!(matches!(
                            at.outcome,
                            Some(Outcome::Completed | Outcome::Refused)
                        ));
                        continue;
                    }
                    let rests = match standing {
                        Q::Pending => at.state == Blocked,
                        Q::Running => {
                            at.state == Active
                                && (run.is_none() || attempt.and_then(|a| a.run) == run)
                        }
                        Q::Succeeded => at.outcome == Some(Outcome::Completed),
                        Q::Failed => at.outcome == Some(Outcome::Failed),
                        Q::Cancelled => at.outcome == Some(Outcome::Cancelled),
                        Q::Held => at.state == Uncertain,
                        Q::Gone => matches!(at.state, Settled | Uncertain),
                    };
                    assert!(rests, "{start:?} toward {queue:?} rests at {at:?}");
                    assert!(!matches!(at.state, Queued | Waiting));
                }
            }
        }
        assert!(checked > 500, "{checked}");
    }
}
