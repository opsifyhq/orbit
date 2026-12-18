//! What a provider adapter and a worker must guarantee before work counts as
//! verified, and the decision that refuses the work when one is missing. ADR 0020.
//!
//! A guarantee is a property proven by tests against the real control plane, not a
//! feature a connector happens to have. `merge_requests.create` existing in the
//! worker does not make a merge request verified.
use crate::completion::{GithubCompletionPolicy, GithubGoal};
use crate::work::CodeHostKind;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};

/// One guarantee of the delivery chain. The names are the wire format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Guarantee {
    /// The expected result is frozen by the control plane before the run (#654).
    FrozenPolicy,
    /// The source is scanned past records it cannot queue, within a budget (#660).
    SourcePagination,
    /// A task starts only after its claim on the source is confirmed (#661).
    ClaimRecovery,
    /// Checks run in the worker against the exact revision and report it (#655).
    CheckReceipts,
    /// Approvals are bound to the Git objects reviewed and consumed once, and the
    /// reviewer is shown that exact change (#656, #659).
    ExactReview,
    /// The broker records what it is about to write before writing it (#657).
    WriteReceipts,
    /// The control plane reads the change request and the pushed revision back from
    /// the remote before crediting them (#657).
    RemoteVerification,
    /// The link between the change request and the issue comes from the provider's
    /// own closing reference, not from text (#657).
    AuthoritativeIssueLinks,
    /// The issue's comment and labels are written as separate, resumable operations
    /// that only touch what the platform owns (#662).
    IssueSync,
    /// An attempt that wrote and did not complete holds the item until an operator
    /// resolves it against the remote (#663).
    WriteRecovery,
    /// Work is bound to the provider's stable repository id, not to a path. New in
    /// version 2; version 1 evidence never has it.
    StableIdentity,
    /// The harness is handed no credential for the code host, and none is stored
    /// where its command-line tools look by default: no CLI token in its environment,
    /// no Git credential helper, stored login or SSH key in its home. A credentialed
    /// write can then only pass the broker, where it is policed and recorded (#703).
    /// It is not a sandbox: it says nothing about the network, and nothing about a
    /// process that reads the worker's own memory.
    BrokerOnlyWrites,
}

/// Who has to provide a guarantee.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Party {
    /// The control plane's adapter for the code host.
    Adapter,
    /// The worker that runs the attempt, for that provider.
    Worker,
}

impl Guarantee {
    pub const ALL: [Self; 12] = [
        Self::FrozenPolicy,
        Self::SourcePagination,
        Self::ClaimRecovery,
        Self::CheckReceipts,
        Self::ExactReview,
        Self::WriteReceipts,
        Self::RemoteVerification,
        Self::AuthoritativeIssueLinks,
        Self::IssueSync,
        Self::WriteRecovery,
        Self::StableIdentity,
        Self::BrokerOnlyWrites,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FrozenPolicy => "frozen_policy",
            Self::SourcePagination => "source_pagination",
            Self::ClaimRecovery => "claim_recovery",
            Self::CheckReceipts => "check_receipts",
            Self::ExactReview => "exact_review",
            Self::WriteReceipts => "write_receipts",
            Self::RemoteVerification => "remote_verification",
            Self::AuthoritativeIssueLinks => "authoritative_issue_links",
            Self::IssueSync => "issue_sync",
            Self::WriteRecovery => "write_recovery",
            Self::StableIdentity => "stable_identity",
            Self::BrokerOnlyWrites => "broker_only_writes",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.as_str() == value)
    }

    pub fn party(self) -> Party {
        match self {
            Self::CheckReceipts
            | Self::ExactReview
            | Self::WriteReceipts
            | Self::BrokerOnlyWrites => Party::Worker,
            _ => Party::Adapter,
        }
    }
}

/// A set of guarantees. On the wire it is a sorted list of names. A name this build
/// does not know is dropped when read: a newer peer may declare more, and a guarantee
/// nobody here can check grants nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuaranteeSet(BTreeSet<Guarantee>);

impl GuaranteeSet {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn of(guarantees: impl IntoIterator<Item = Guarantee>) -> Self {
        Self(guarantees.into_iter().collect())
    }

    pub fn has(&self, guarantee: Guarantee) -> bool {
        self.0.contains(&guarantee)
    }

    pub fn iter(&self) -> impl Iterator<Item = Guarantee> + '_ {
        self.0.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn without(mut self, guarantee: Guarantee) -> Self {
        self.0.remove(&guarantee);
        self
    }
}

impl Serialize for GuaranteeSet {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|g| g.as_str()))
    }
}

impl<'de> Deserialize<'de> for GuaranteeSet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let names = Vec::<String>::deserialize(deserializer)?;
        Ok(Self(
            names.iter().filter_map(|n| Guarantee::parse(n)).collect(),
        ))
    }
}

/// What a worker says it guarantees, per provider. Optional on the wire: a worker
/// that sends none guarantees nothing, whatever its version string says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerGuarantees {
    #[serde(default)]
    pub version: u8,
    /// Keyed by the code host's name (`github`, `gitlab`). A name this build does not
    /// know is kept and never looked up, so a newer worker's declaration still
    /// parses.
    #[serde(default)]
    pub code_hosts: BTreeMap<String, GuaranteeSet>,
    /// What the worker can do for a run beside what it guarantees for a code host
    /// ([`WORKER_STORES_EVIDENCE`]). A name this build does not know grants nothing,
    /// and an API from before the field drops it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub serves: Vec<String>,
}

/// What a worker declares under `serves` when its broker gives a run from a work
/// contract the tool to store the artifact the contract requires (#740).
const STORES_EVIDENCE: &str = "stores-evidence";

/// The requirement of an execution whose work contract asks for a stored artifact:
/// only a worker that serves the tool for it may take the run. A worker from before
/// that has no such tool, and the run would end without its evidence.
pub const WORKER_STORES_EVIDENCE: &str = "worker:stores-evidence";

/// What every worker of this build serves.
pub fn served_by_this_build() -> Vec<String> {
    vec![STORES_EVIDENCE.to_owned()]
}

/// Whether an entry comes from a run's completion policy (#703): a guarantee for a
/// code host. The control plane's own entries and what a worker serves do not.
pub fn owed_under_policy(entry: &str) -> bool {
    !owed_by_control_plane(entry) && entry != WORKER_STORES_EVIDENCE
}

/// The version of the worker's declaration this build sends and credits.
///
/// - 1: the inventory of files and variables in the worker's home.
/// - 2 (#703): also the test whether the operating system's keychain is in reach.
///
/// The version is raised when a guarantee comes to mean more than it did: a worker
/// of the older version cannot have tested it, and the names it declares are the
/// same. Only the exact version is credited. An older worker is refused work under
/// a completion policy until it is replaced, and so is a newer worker by an older
/// API: upgrade the API first, then the workers.
pub const WORKER_GUARANTEES_VERSION: u8 = 2;

/// How a worker's declaration relates to what this build credits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeclarationAge {
    /// The worker sent no declaration.
    None,
    /// Built before this build's version: replace the worker.
    Older,
    Current,
    /// Built after this build's version: upgrade the API.
    Newer,
}

impl WorkerGuarantees {
    /// Where a declaration stands against this build's version.
    pub fn age(declared: Option<&Self>) -> DeclarationAge {
        match declared.map(|d| d.version.cmp(&WORKER_GUARANTEES_VERSION)) {
            None => DeclarationAge::None,
            Some(std::cmp::Ordering::Less) => DeclarationAge::Older,
            Some(std::cmp::Ordering::Equal) => DeclarationAge::Current,
            Some(std::cmp::Ordering::Greater) => DeclarationAge::Newer,
        }
    }

    /// The worker's guarantees for one provider. A declaration of a version this
    /// build does not know counts as none.
    pub fn for_provider(declared: Option<&Self>, provider: CodeHostKind) -> GuaranteeSet {
        declared
            .filter(|d| d.version == WORKER_GUARANTEES_VERSION)
            .and_then(|d| d.code_hosts.get(provider.as_str()))
            .map(|set| GuaranteeSet::of(set.iter().filter(|g| g.party() == Party::Worker)))
            .unwrap_or_default()
    }

    /// Everything a worker of this build can guarantee, for the given code hosts.
    /// The worker sends it only for hosts where it found no ambient credential.
    pub fn of_this_build(hosts: impl IntoIterator<Item = CodeHostKind>) -> Self {
        let all = || {
            GuaranteeSet::of(
                Guarantee::ALL
                    .into_iter()
                    .filter(|g| g.party() == Party::Worker),
            )
        };
        Self {
            version: WORKER_GUARANTEES_VERSION,
            code_hosts: hosts
                .into_iter()
                .map(|host| (host.as_str().to_owned(), all()))
                .collect(),
            serves: served_by_this_build(),
        }
    }

    /// The declaration without one guarantee for one code host: what the control
    /// plane credits when it knows the guarantee cannot hold there, for instance
    /// because it would itself hand the harness a token for that host.
    pub fn without(mut self, host: CodeHostKind, guarantee: Guarantee) -> Self {
        if let Some(set) = self.code_hosts.remove(host.as_str()) {
            self.code_hosts
                .insert(host.as_str().to_owned(), set.without(guarantee));
        }
        self
    }

    /// The declaration as `host:guarantee` entries, the form a queued execution's
    /// requirement is compared with (`worker_requirement`). Only what `for_provider`
    /// would credit is listed.
    pub fn entries(declared: Option<&Self>) -> Vec<String> {
        CodeHostKind::ALL
            .into_iter()
            .flat_map(|host| {
                Self::for_provider(declared, host)
                    .iter()
                    .map(move |g| entry(host, g))
                    .collect::<Vec<_>>()
            })
            .chain(
                declared
                    .filter(|d| d.version == WORKER_GUARANTEES_VERSION)
                    .filter(|d| d.serves.iter().any(|name| name == STORES_EVIDENCE))
                    .map(|_| WORKER_STORES_EVIDENCE.to_owned()),
            )
            .collect()
    }
}

/// The requirement of an execution that carries a work contract: it is handed out
/// only by a control plane that narrows the run to that contract (ADR 0026).
///
/// It has the shape of a worker requirement and is not one. No worker declares it:
/// the API that serves a claim adds it to what it credits, and an API from before
/// the narrowing existed does not, so such a replica leaves the execution queued
/// instead of serving it with everything its agent may do.
pub const CONTROL_PLANE_NARROWS: &str = "control-plane:narrows-work-contract";

/// What a step of a team's run from a work contract also asks of the control plane:
/// that it narrows a run whose contract names a team. The API that first credited
/// [`CONTROL_PLANE_NARROWS`] narrows only a run whose contract names its agent and
/// refuses the context of any other, so it must not claim such a step. It does not
/// credit this entry and leaves the step queued.
pub const CONTROL_PLANE_NARROWS_TEAM: &str = "control-plane:narrows-team-work";

/// Whether an entry is owed by the control plane and not by a worker.
pub fn owed_by_control_plane(entry: &str) -> bool {
    entry == CONTROL_PLANE_NARROWS || entry == CONTROL_PLANE_NARROWS_TEAM
}

fn entry(host: CodeHostKind, guarantee: Guarantee) -> String {
    format!("{}:{}", host.as_str(), guarantee.as_str())
}

/// What a worker must have declared before it may be handed an attempt under a
/// completion policy: the worker-owed part of `required`, as `host:guarantee`
/// entries. A worker whose declaration covers them may take the work; any other
/// leaves it queued for one that does (ADR 0020). What the adapter owes is not part
/// of this: no worker can make up for it, and the evaluator caps the result instead.
pub fn worker_requirement(
    host: CodeHostKind,
    version: ContractVersion,
    goal: GoalKind,
) -> Vec<String> {
    required(version, goal)
        .iter()
        .filter(|g| g.party() == Party::Worker)
        .map(|g| entry(host, g))
        .collect()
}

/// How an attempt under a completion policy may touch its code host (#703).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionProfile {
    /// The task reads the issue and changes nothing: the broker is given the read
    /// capabilities of the code host only, and a write intent is refused.
    IssueRead,
    /// The task ends in a reviewed, tested change request: every write to the code
    /// host passes the broker, is recorded before it is made and is read back.
    SupervisedChange,
}

impl ExecutionProfile {
    pub fn of(goal: GoalKind) -> Self {
        match goal {
            GoalKind::ReadOnly => Self::IssueRead,
            GoalKind::TestedChange => Self::SupervisedChange,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::IssueRead => "issue_read",
            Self::SupervisedChange => "supervised_change",
        }
    }

    /// Whether the broker may write to the code host at all under this profile.
    pub fn may_write(self) -> bool {
        self == Self::SupervisedChange
    }
}

/// Environment variable names ORBIT treats as a credential for a code host's
/// command-line tools. A run under a completion policy is never given one, whatever
/// it would resolve to: the name alone makes a tool use it. The list is ORBIT's own
/// and is not claimed to be complete; a secret under another name is caught only
/// when it is the code-host connection's own credential.
pub fn ambient_credential_names(host: CodeHostKind) -> &'static [&'static str] {
    match host {
        CodeHostKind::Github => &[
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
        ],
        CodeHostKind::Gitlab => &[
            "GITLAB_TOKEN",
            "GITLAB_ACCESS_TOKEN",
            "OAUTH_TOKEN",
            "CI_JOB_TOKEN",
        ],
    }
}

pub fn is_ambient_credential_name(host: CodeHostKind, name: &str) -> bool {
    ambient_credential_names(host)
        .iter()
        .any(|known| known.eq_ignore_ascii_case(name))
}

/// A narrowly qualified adapter profile. Never use as a provider-wide default.
/// The caller must attest the same profile at capture and verification (ADR 0020).
pub fn gitlab_ce_19_6_4_project() -> GuaranteeSet {
    use Guarantee::*;
    GuaranteeSet::of([
        FrozenPolicy,
        SourcePagination,
        ClaimRecovery,
        RemoteVerification,
        AuthoritativeIssueLinks,
        IssueSync,
        WriteRecovery,
        StableIdentity,
    ])
}

/// What the control plane's adapter for a provider guarantees in this build.
///
/// GitHub: what #681 to #691 proved, on a repository path (no stable id yet).
/// GitLab has no unconditional guarantees. The narrowly scoped live profile
/// requires evidence from a particular project and instance (#762).
pub fn adapter_guarantees(provider: CodeHostKind) -> GuaranteeSet {
    match provider {
        CodeHostKind::Github => GuaranteeSet::of(
            Guarantee::ALL
                .into_iter()
                .filter(|g| g.party() == Party::Adapter && *g != Guarantee::StableIdentity),
        ),
        CodeHostKind::Gitlab => GuaranteeSet::none(),
    }
}

/// What a goal needs before its result may be called verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalKind {
    /// The task changes nothing in the repository.
    ReadOnly,
    /// The task ends in a tested change request that closes the issue.
    TestedChange,
}

impl GoalKind {
    pub fn of_v1(policy: &GithubCompletionPolicy) -> Self {
        match policy {
            GithubCompletionPolicy::V1 {
                goal: GithubGoal::ReadOnly {},
            } => Self::ReadOnly,
            GithubCompletionPolicy::V1 {
                goal: GithubGoal::TestedPullRequest { .. },
            } => Self::TestedChange,
        }
    }
}

/// The contract version a run is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractVersion {
    /// ADR 0019: GitHub, repository named by path.
    V1,
    /// ADR 0020: any provider, repository named by stable id.
    V2,
}

pub fn required(version: ContractVersion, goal: GoalKind) -> GuaranteeSet {
    use Guarantee::*;
    // Every goal relies on the broker being the only credentialed way to the code
    // host: a read-only result means nothing if a shell could have written.
    let mut set = vec![
        FrozenPolicy,
        SourcePagination,
        ClaimRecovery,
        IssueSync,
        BrokerOnlyWrites,
    ];
    if goal == GoalKind::TestedChange {
        set.extend([
            CheckReceipts,
            ExactReview,
            WriteReceipts,
            RemoteVerification,
            AuthoritativeIssueLinks,
            WriteRecovery,
        ]);
    }
    if version == ContractVersion::V2 {
        set.push(StableIdentity);
    }
    GuaranteeSet::of(set)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingGuarantee {
    #[serde(serialize_with = "name")]
    pub guarantee: Guarantee,
    pub party: Party,
}

fn name<S: Serializer>(guarantee: &Guarantee, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(guarantee.as_str())
}

/// The work may not start as verified work: these guarantees are missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Refusal {
    pub code_host: CodeHostKind,
    pub missing: Vec<MissingGuarantee>,
}

impl Refusal {
    /// Only the worker is short. Another worker may do: the work waits for one, as
    /// work that needs a tool waits for a worker that has it (ADR 0018). When the
    /// provider adapter is short no worker helps, and the work is refused.
    pub fn another_worker_may_do(&self) -> bool {
        self.missing.iter().all(|m| m.party == Party::Worker)
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let of = |party| {
            self.missing
                .iter()
                .filter(|m| m.party == party)
                .map(|m| m.guarantee.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let (adapter, worker) = (of(Party::Adapter), of(Party::Worker));
        write!(
            f,
            "Verified delivery is not available for this {} item.",
            self.code_host.as_str()
        )?;
        if !adapter.is_empty() {
            write!(f, " This ORBIT version does not guarantee: {adapter}.")?;
        }
        if !worker.is_empty() {
            write!(f, " The worker does not guarantee: {worker}.")?;
        }
        Ok(())
    }
}

/// Decide, before dispatch, whether everything a goal requires is guaranteed by the
/// provider adapter and by the worker that would run it. Nothing is inferred: a
/// missing declaration is an empty one.
pub fn negotiate(
    provider: CodeHostKind,
    required: &GuaranteeSet,
    provided: &GuaranteeSet,
    worker: Option<&WorkerGuarantees>,
) -> Result<(), Refusal> {
    let worker = WorkerGuarantees::for_provider(worker, provider);
    let missing: Vec<_> = required
        .iter()
        .filter(|g| match g.party() {
            Party::Adapter => !provided.has(*g),
            Party::Worker => !worker.has(*g),
        })
        .map(|guarantee| MissingGuarantee {
            guarantee,
            party: guarantee.party(),
        })
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(Refusal {
            code_host: provider,
            missing,
        })
    }
}

/// What a stored run's evidence was recorded under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceBasis {
    /// No frozen policy: a run from before ADR 0019, a direct start, a source without
    /// a policy, or a worker that sent no receipts.
    Legacy,
    /// A version 1 GitHub snapshot with its receipts (ADR 0019).
    GithubV1,
}

impl EvidenceBasis {
    /// The most evidence of this kind can prove. It is a ceiling, not a finding: a
    /// version 1 run whose worker sent no receipts proves less, and what it proved
    /// is in its stored delivery result. Reading old evidence never adds a guarantee
    /// it was not recorded under: legacy runs prove nothing, and version 1 never
    /// proves a stable identity.
    pub fn ceiling(self) -> GuaranteeSet {
        match self {
            Self::Legacy => GuaranteeSet::none(),
            // Neither was recorded for a version 1 run: the repository was named by
            // path, and no worker declared what its harness could reach (#703).
            Self::GithubV1 => GuaranteeSet::of(Guarantee::ALL)
                .without(Guarantee::StableIdentity)
                .without(Guarantee::BrokerOnlyWrites),
        }
    }

    /// What a stored run may be shown as.
    ///
    /// The delivery result the version 1 evaluator stored decides, and only
    /// `completed` is verified. A snapshot alone proves nothing, and a result is
    /// never recomputed under newer rules. An attempt an operator reconciled (#663)
    /// keeps its stored result; it is shown as accepted by an operator, which is not
    /// the same claim. No stored run is a version 2 result.
    pub fn status(
        self,
        stored: Option<crate::completion::Delivery>,
        reconciled: bool,
    ) -> StoredStatus {
        use crate::completion::Delivery;
        match (self, stored) {
            (Self::GithubV1, Some(Delivery::Completed)) => {
                StoredStatus::Verified(ContractVersion::V1)
            }
            (Self::GithubV1, Some(_)) if reconciled => StoredStatus::AcceptedByOperator,
            _ => StoredStatus::NotVerified,
        }
    }
}

/// What a stored run may be shown as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredStatus {
    /// The evaluator of this version found every requirement met.
    Verified(ContractVersion),
    /// The evaluator did not complete it. An operator accepted the change request
    /// after a fresh comparison with the remote verified it (#663). The stored result
    /// and the resolution both stay on record.
    AcceptedByOperator,
    NotVerified,
}

#[cfg(test)]
mod tests {
    use super::*;
    use CodeHostKind::*;
    use Guarantee::*;

    fn current_worker(provider: CodeHostKind) -> WorkerGuarantees {
        WorkerGuarantees::of_this_build([provider])
    }

    #[test]
    fn names_are_stable_and_unknown_ones_grant_nothing() {
        for guarantee in Guarantee::ALL {
            assert_eq!(Guarantee::parse(guarantee.as_str()), Some(guarantee));
        }
        let set: GuaranteeSet =
            serde_json::from_str(r#"["write_receipts","teleportation","check_receipts"]"#).unwrap();
        assert_eq!(set, GuaranteeSet::of([CheckReceipts, WriteReceipts]));
        assert_eq!(
            serde_json::to_string(&set).unwrap(),
            r#"["check_receipts","write_receipts"]"#
        );
    }

    #[test]
    fn github_v1_work_is_accepted_and_gitlab_is_refused_before_dispatch() {
        let tested = required(ContractVersion::V1, GoalKind::TestedChange);
        assert_eq!(
            negotiate(
                Github,
                &tested,
                &adapter_guarantees(Github),
                Some(&current_worker(Github))
            ),
            Ok(())
        );
        // GitLab can create merge requests. Nothing about them is verified yet.
        let refusal = negotiate(
            Gitlab,
            &tested,
            &adapter_guarantees(Gitlab),
            Some(&current_worker(Github)),
        )
        .unwrap_err();
        assert_eq!(refusal.missing.len(), tested.iter().count());
        let text = refusal.to_string();
        assert!(text.contains("gitlab item"), "{text}");
        assert!(text.contains("does not guarantee: frozen_policy"), "{text}");
        assert!(
            text.contains("worker does not guarantee: check_receipts"),
            "{text}"
        );
        // Even a read-only GitLab task is not verified work yet.
        assert!(negotiate(
            Gitlab,
            &required(ContractVersion::V1, GoalKind::ReadOnly),
            &adapter_guarantees(Gitlab),
            None
        )
        .is_err());
    }

    #[test]
    fn a_worker_guarantees_only_what_it_declares_for_that_provider() {
        let tested = required(ContractVersion::V1, GoalKind::TestedChange);
        let provided = adapter_guarantees(Github);
        let worker_missing = |worker: Option<&WorkerGuarantees>| {
            negotiate(Github, &tested, &provided, worker)
                .err()
                .map(|r| {
                    r.missing
                        .into_iter()
                        .map(|m| m.guarantee)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let all = vec![CheckReceipts, ExactReview, WriteReceipts, BrokerOnlyWrites];
        // An old worker sends no declaration. Its version string is not consulted.
        assert_eq!(worker_missing(None), all);
        // A declaration for another provider.
        assert_eq!(worker_missing(Some(&current_worker(Gitlab))), all);
        // A declaration of a version this build does not know.
        let future = WorkerGuarantees {
            version: 9,
            ..current_worker(Github)
        };
        assert_eq!(worker_missing(Some(&future)), all);
        assert_eq!(WorkerGuarantees::age(Some(&future)), DeclarationAge::Newer);
        // #703: a worker built before the keychain test declares the same names
        // under the version before. It is credited with nothing.
        let before = WorkerGuarantees {
            version: WORKER_GUARANTEES_VERSION - 1,
            ..current_worker(Github)
        };
        assert_eq!(worker_missing(Some(&before)), all);
        assert_eq!(WorkerGuarantees::age(Some(&before)), DeclarationAge::Older);
        assert_eq!(WorkerGuarantees::age(None), DeclarationAge::None);
        assert_eq!(
            WorkerGuarantees::age(Some(&current_worker(Github))),
            DeclarationAge::Current
        );
        assert!(worker_missing(Some(&current_worker(Github))).is_empty());
        // A partial one.
        let mut partial = current_worker(Github);
        partial.code_hosts.insert(
            "github".into(),
            GuaranteeSet::of([CheckReceipts, WriteReceipts]),
        );
        assert_eq!(
            worker_missing(Some(&partial)),
            vec![ExactReview, BrokerOnlyWrites]
        );
        // A worker cannot declare what only the control plane can do.
        let mut overreach = current_worker(Github);
        overreach
            .code_hosts
            .insert("gitlab".into(), GuaranteeSet::of(Guarantee::ALL));
        let refusal = negotiate(
            Gitlab,
            &tested,
            &adapter_guarantees(Gitlab),
            Some(&overreach),
        )
        .unwrap_err();
        assert!(refusal.missing.iter().all(|m| m.party == Party::Adapter));
        assert!(refusal
            .missing
            .iter()
            .any(|m| m.guarantee == RemoteVerification));
        // A read-only task needs one thing from the worker (#703): that its harness
        // has no credentialed way to the code host past the broker. Without it a
        // "changed nothing" result could not be told from a write nobody recorded.
        let read_only = required(ContractVersion::V1, GoalKind::ReadOnly);
        let refusal = negotiate(Github, &read_only, &provided, None).unwrap_err();
        assert_eq!(
            refusal.missing,
            vec![MissingGuarantee {
                guarantee: BrokerOnlyWrites,
                party: Party::Worker
            }]
        );
        assert!(refusal.another_worker_may_do());
        assert_eq!(
            negotiate(Github, &read_only, &provided, Some(&current_worker(Github))),
            Ok(())
        );
        // The wire form: absent fields are an empty declaration.
        let empty: WorkerGuarantees = serde_json::from_str("{}").unwrap();
        assert_eq!(worker_missing(Some(&empty)), all);
        let sent: WorkerGuarantees = serde_json::from_value(serde_json::json!({
            "version": 2,
            "codeHosts": {"github": [
                "check_receipts", "exact_review", "write_receipts", "broker_only_writes"
            ]},
            "serves": ["stores-evidence"]
        }))
        .unwrap();
        assert_eq!(sent, current_worker(Github));
        // A newer worker names a code host this build does not know. The rest counts.
        let newer: WorkerGuarantees = serde_json::from_value(serde_json::json!({
            "version": 2,
            "codeHosts": {
                "forgejo": ["write_receipts"],
                "github": [
                    "check_receipts", "exact_review", "write_receipts",
                    "broker_only_writes", "something_new"
                ]
            }
        }))
        .unwrap();
        assert_eq!(worker_missing(Some(&newer)), vec![]);
    }

    #[test]
    fn version_2_needs_a_stable_identity_that_no_adapter_has_yet() {
        for provider in [Github, Gitlab] {
            let refusal = negotiate(
                provider,
                &required(ContractVersion::V2, GoalKind::TestedChange),
                &adapter_guarantees(provider),
                Some(&current_worker(provider)),
            )
            .unwrap_err();
            assert!(refusal.missing.contains(&MissingGuarantee {
                guarantee: StableIdentity,
                party: Party::Adapter
            }));
        }
    }

    #[test]
    fn old_evidence_keeps_its_status_and_gains_none() {
        use crate::completion::Delivery;
        use StoredStatus::*;
        let v1 = EvidenceBasis::GithubV1;
        // A stored version 1 result stays verified, as version 1 and nothing newer.
        assert_eq!(
            v1.status(Some(Delivery::Completed), false),
            Verified(ContractVersion::V1)
        );
        assert_eq!(
            v1.status(Some(Delivery::Completed), true),
            Verified(ContractVersion::V1)
        );
        // A snapshot whose run stored no result (a worker that sent no receipts, a run
        // that never finished) is not verified, and neither is any other result.
        assert_eq!(v1.status(None, false), NotVerified);
        // A resolution without a stored result is not an acceptance of anything.
        assert_eq!(v1.status(None, true), NotVerified);
        for delivery in [
            Delivery::Pending,
            Delivery::Incomplete,
            Delivery::Partial,
            Delivery::ValidationFailed,
            Delivery::Rejected,
            Delivery::Cancelled,
            Delivery::Uncertain,
            Delivery::Unverified,
        ] {
            assert_eq!(v1.status(Some(delivery), false), NotVerified);
            // Reconciled by an operator after a verified comparison (#663): accepted,
            // and not the same claim as verified.
            assert_eq!(v1.status(Some(delivery), true), AcceptedByOperator);
        }
        // Without a frozen policy nothing is verified, whatever was stored.
        for reconciled in [false, true] {
            assert_eq!(
                EvidenceBasis::Legacy.status(Some(Delivery::Completed), reconciled),
                NotVerified
            );
        }
        assert!(EvidenceBasis::Legacy.ceiling().is_empty());
        // Version 1 named the repository by path.
        assert!(!v1.ceiling().has(StableIdentity));
        let v2 = required(ContractVersion::V2, GoalKind::TestedChange);
        assert!(!v2.iter().all(|g| v1.ceiling().has(g)));
    }

    #[test]
    fn a_short_worker_makes_work_wait_and_a_short_adapter_refuses_it() {
        let tested = required(ContractVersion::V1, GoalKind::TestedChange);
        let old_worker = negotiate(Github, &tested, &adapter_guarantees(Github), None).unwrap_err();
        assert!(old_worker.another_worker_may_do());
        let gitlab = negotiate(
            Gitlab,
            &tested,
            &adapter_guarantees(Gitlab),
            Some(&current_worker(Gitlab)),
        )
        .unwrap_err();
        assert!(!gitlab.another_worker_may_do());
    }

    #[test]
    fn every_guarantee_has_one_party_and_github_covers_version_1() {
        let worker = WorkerGuarantees::for_provider(Some(&current_worker(Github)), Github);
        let provided = adapter_guarantees(Github);
        for guarantee in required(ContractVersion::V1, GoalKind::TestedChange).iter() {
            assert!(
                provided.has(guarantee) ^ worker.has(guarantee),
                "{}",
                guarantee.as_str()
            );
        }
        assert!(adapter_guarantees(Gitlab).is_empty());
    }

    /// #740: a run that has to store evidence asks for a worker with the tool for it.
    /// That is not a policy's requirement, and an older declaration does not cover it.
    #[test]
    fn a_worker_says_whether_it_can_store_a_runs_evidence() {
        let entry = WORKER_STORES_EVIDENCE.to_owned();
        let current = WorkerGuarantees::of_this_build([]);
        assert_eq!(
            WorkerGuarantees::entries(Some(&current)),
            [WORKER_STORES_EVIDENCE]
        );
        let older: WorkerGuarantees = serde_json::from_value(serde_json::json!({
            "version": WORKER_GUARANTEES_VERSION, "codeHosts": {},
        }))
        .unwrap();
        assert!(WorkerGuarantees::entries(Some(&older)).is_empty());
        let newer: WorkerGuarantees = serde_json::from_value(serde_json::json!({
            "version": WORKER_GUARANTEES_VERSION, "serves": ["something-later"],
        }))
        .unwrap();
        assert!(WorkerGuarantees::entries(Some(&newer)).is_empty());
        assert!(!owed_under_policy(&entry) && !owed_by_control_plane(&entry));
        assert!(!owed_under_policy(CONTROL_PLANE_NARROWS));
        assert!(owed_under_policy("github:broker_only_writes"));
    }

    /// #703: what a worker must declare before it is handed policy work, and how its
    /// declaration is compared with that.
    #[test]
    fn policy_work_waits_for_a_worker_that_declares_what_it_needs() {
        use ContractVersion::*;
        // An issue-only read needs a worker whose harness cannot write past the
        // broker, and nothing else of the worker.
        assert_eq!(
            worker_requirement(Github, V1, GoalKind::ReadOnly),
            vec!["github:broker_only_writes"]
        );
        // A supervised change needs all four, for its own code host.
        let change = worker_requirement(Gitlab, V2, GoalKind::TestedChange);
        assert_eq!(
            change,
            vec![
                "gitlab:check_receipts",
                "gitlab:exact_review",
                "gitlab:write_receipts",
                "gitlab:broker_only_writes"
            ]
        );
        // Nothing the adapter owes is asked of a worker: GitLab work is not kept
        // from every worker because its adapter declares nothing.
        assert!(change.iter().all(|entry| {
            let name = entry.split_once(':').unwrap().1;
            Guarantee::parse(name).unwrap().party() == Party::Worker
        }));

        let covers = |declared: Option<&WorkerGuarantees>, needed: &[String]| {
            let entries = WorkerGuarantees::entries(declared);
            needed.iter().all(|entry| entries.contains(entry))
        };
        let both = WorkerGuarantees::of_this_build(CodeHostKind::ALL);
        let github_only = WorkerGuarantees::of_this_build([Github]);
        assert!(covers(Some(&both), &change));
        assert!(!covers(Some(&github_only), &change));
        assert!(covers(
            Some(&github_only),
            &worker_requirement(Github, V1, GoalKind::TestedChange)
        ));
        // No declaration, an unknown version, and an adapter guarantee a worker
        // claims for itself all count for nothing.
        assert!(WorkerGuarantees::entries(None).is_empty());
        let future = WorkerGuarantees {
            version: 9,
            ..both.clone()
        };
        assert!(WorkerGuarantees::entries(Some(&future)).is_empty());
        let mut greedy = WorkerGuarantees::of_this_build([Gitlab]);
        greedy
            .code_hosts
            .insert("gitlab".into(), GuaranteeSet::of(Guarantee::ALL));
        // Beside what a policy asks, a worker says what it serves (#740).
        let mut everything = change.clone();
        everything.push(WORKER_STORES_EVIDENCE.to_owned());
        assert_eq!(WorkerGuarantees::entries(Some(&greedy)), everything);
        // A worker from before #703 declares three guarantees and not the fourth:
        // it gets no policy work of either kind.
        let mut older = WorkerGuarantees::of_this_build([Github]);
        older.code_hosts.insert(
            "github".into(),
            GuaranteeSet::of([CheckReceipts, ExactReview, WriteReceipts]),
        );
        assert!(!covers(
            Some(&older),
            &worker_requirement(Github, V1, GoalKind::ReadOnly)
        ));
        // Work without a policy has no requirement, so every worker covers it.
        assert!(covers(None, &[]));
    }

    #[test]
    fn a_profile_follows_the_goal_and_only_a_supervised_change_may_write() {
        assert_eq!(
            ExecutionProfile::of(GoalKind::ReadOnly),
            ExecutionProfile::IssueRead
        );
        assert_eq!(
            ExecutionProfile::of(GoalKind::TestedChange),
            ExecutionProfile::SupervisedChange
        );
        assert!(!ExecutionProfile::IssueRead.may_write());
        assert!(ExecutionProfile::SupervisedChange.may_write());
        assert_eq!(
            serde_json::to_string(&ExecutionProfile::IssueRead).unwrap(),
            "\"issue_read\""
        );
        assert_eq!(
            ExecutionProfile::SupervisedChange.as_str(),
            "supervised_change"
        );
    }

    #[test]
    fn credential_names_belong_to_their_code_host() {
        for (host, name) in [
            (Github, "GH_TOKEN"),
            (Github, "github_token"),
            (Gitlab, "GITLAB_TOKEN"),
        ] {
            assert!(is_ambient_credential_name(host, name), "{name}");
        }
        assert!(!is_ambient_credential_name(Github, "GITLAB_TOKEN"));
        assert!(!is_ambient_credential_name(Gitlab, "GH_TOKEN"));
        assert!(!is_ambient_credential_name(Github, "PATH"));
    }

    #[test]
    fn version_1_evidence_never_proves_what_no_worker_declared() {
        let ceiling = EvidenceBasis::GithubV1.ceiling();
        assert!(!ceiling.has(BrokerOnlyWrites));
        assert!(!ceiling.has(StableIdentity));
        assert!(ceiling.has(WriteReceipts));
    }
}
