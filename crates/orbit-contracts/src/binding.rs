//! What one attempt is bound to, for every provider. See ADR 0020.
//!
//! Version 1 (`completion::GithubCompletionSnapshot`, ADR 0019) stays exactly as it
//! is stored: its types refuse unknown fields and are compared for equality on every
//! replay, so nothing is added to them. Version 2 is a new record beside it. Version
//! 1 records are read through `from_v1`, which gives them the identity they had (a
//! path on one instance) and no more.
use crate::completion::GithubCompletionSnapshot;
use crate::proposal::{branch_name, valid_oid};
use orbit_domain::canonical_checksum;
use orbit_domain::guarantees::{ContractVersion, EvidenceBasis, GoalKind};
use orbit_domain::work::{
    ChangeRequestRef, CodeHost, CodeHostKind, IdentityStrength, RepositoryRef, Revision, Sameness,
    WorkItemRef,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const BINDING_VERSION: u8 = 2;

/// The expected result, named without a provider. Version 1 policies map onto it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Goal {
    ReadOnly {},
    /// A change request (pull request or merge request) into `baseBranch` from a
    /// branch under `headPrefix`, with these checks passing on its head, that closes
    /// the issue.
    TestedChange {
        #[serde(rename = "baseBranch")]
        base_branch: String,
        #[serde(rename = "headPrefix")]
        head_prefix: String,
        #[serde(rename = "requiredChecks")]
        required_checks: Vec<String>,
    },
}

impl Goal {
    /// The goal as the one evaluator reads it (`orbit_domain::completion`).
    pub fn as_ref(&self) -> orbit_domain::completion::GoalRef<'_> {
        use orbit_domain::completion::GoalRef;
        match self {
            Self::ReadOnly {} => GoalRef::ReadOnly,
            Self::TestedChange {
                base_branch,
                head_prefix,
                required_checks,
            } => GoalRef::TestedChange {
                base_branch,
                head_prefix,
                required_checks,
            },
        }
    }

    pub fn kind(&self) -> GoalKind {
        match self {
            Self::ReadOnly {} => GoalKind::ReadOnly,
            Self::TestedChange { .. } => GoalKind::TestedChange,
        }
    }

    pub fn from_v1(policy: &orbit_domain::completion::GithubCompletionPolicy) -> Self {
        use orbit_domain::completion::{GithubCompletionPolicy::V1, GithubGoal};
        match policy {
            V1 {
                goal: GithubGoal::ReadOnly {},
            } => Self::ReadOnly {},
            V1 {
                goal:
                    GithubGoal::TestedPullRequest {
                        base_branch,
                        head_prefix,
                        required_checks,
                    },
            } => Self::TestedChange {
                base_branch: base_branch.clone(),
                head_prefix: head_prefix.clone(),
                required_checks: required_checks.clone(),
            },
        }
    }
}

/// One attempt's binding: the work, the expected result, the attempt and the
/// credential used for it. Everything in here is resolved by the control plane
/// before the run; nothing comes from the harness, the broker or the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryBinding {
    pub version: u8,
    pub work: WorkItemRef,
    pub goal: Goal,
    /// Version of the policy the goal was read from, and the hash of that policy as
    /// stored, so a later edit of the team is not mistaken for this run's policy.
    pub policy_version: String,
    pub policy_hash: String,
    /// The team run that is this attempt.
    pub attempt: Uuid,
    /// The connection whose credential reads and writes for this attempt. It names a
    /// credential, not the work: `resource_digest` does not cover it, and
    /// `with_connection` replaces it without making the work other work.
    pub connection_id: Uuid,
}

impl DeliveryBinding {
    pub fn capture(
        work: WorkItemRef,
        goal: Goal,
        policy_version: &str,
        policy_hash: &str,
        attempt: Uuid,
        connection_id: Uuid,
    ) -> Result<Self, &'static str> {
        let binding = Self {
            version: BINDING_VERSION,
            work,
            goal,
            policy_version: policy_version.to_owned(),
            policy_hash: policy_hash.to_owned(),
            attempt,
            connection_id,
        };
        binding.validate()?;
        Ok(binding)
    }

    /// A version 2 binding names its repository by stable id. One that does not is
    /// refused, not downgraded.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.version != BINDING_VERSION {
            return Err("unsupported binding version");
        }
        let repository = &self.work.repository;
        if repository.strength() != IdentityStrength::Stable {
            return Err("a version 2 binding needs the provider's stable repository id");
        }
        // Stored values are checked again: a binding is read back from the database.
        RepositoryRef::new(repository.instance.clone(), repository.id, &repository.path)?;
        WorkItemRef::new(self.work.tenant, repository.clone(), self.work.issue)?;
        let hash = &self.policy_hash;
        if self.policy_version.is_empty()
            || hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            || self.attempt.is_nil()
            || self.connection_id.is_nil()
        {
            return Err("incomplete binding");
        }
        Ok(())
    }

    /// Identifies the work and the expected result, whatever attempt or credential.
    /// The repository's path is left out: a rename does not change it.
    pub fn resource_digest(&self) -> String {
        let work = &self.work;
        canonical_checksum(&(
            work.tenant,
            &work.repository.instance,
            work.repository.id,
            work.issue,
            &self.goal,
            &self.policy_version,
            &self.policy_hash,
        ))
    }

    /// Identifies this attempt on that work. Evidence of version 2 carries it, so a
    /// receipt, a check report or a review cannot be moved to another attempt,
    /// project, tenant or policy.
    pub fn attempt_digest(&self) -> String {
        canonical_checksum(&(self.resource_digest(), self.attempt))
    }

    /// The same binding read or written through another connection, for example after
    /// the original one was replaced. The digests do not change.
    pub fn with_connection(&self, connection_id: Uuid) -> Self {
        Self {
            connection_id,
            ..self.clone()
        }
    }

    /// Whether evidence that carries `digest` belongs to this attempt.
    pub fn owns(&self, digest: &str) -> bool {
        digest == self.attempt_digest()
    }

    /// The same work, goal and policy for another attempt: a rerun. The resource
    /// digest stays, the attempt digest changes, so evidence of the first attempt is
    /// not evidence of the second.
    pub fn for_attempt(&self, attempt: Uuid) -> Self {
        Self {
            attempt,
            ..self.clone()
        }
    }

    /// Freeze a binding from a work source policy (#695). `key` is the queue item's
    /// key (`<project>#<issue>`), and `item_repository` and `payload_repository` are
    /// the repository the item and its payload name, when they name one. Each must be
    /// the resolved repository: by path without case, or by the provider's id when
    /// the source was configured with one. Anything else is refused, never ignored.
    #[allow(clippy::too_many_arguments)]
    pub fn freeze(
        tenant: Uuid,
        repository: RepositoryRef,
        key: &str,
        item_repository: Option<&str>,
        payload_repository: Option<&str>,
        policy: &orbit_domain::completion::GithubCompletionPolicy,
        attempt: Uuid,
        connection_id: Uuid,
    ) -> Result<Self, &'static str> {
        policy.validate()?;
        let invalid = "the completion policy requires an item that names its project and issue";
        let (project, number) = key.rsplit_once('#').ok_or(invalid)?;
        let issue = number.parse::<u64>().map_err(|_| invalid)?;
        if issue == 0 || issue.to_string() != number {
            return Err(invalid);
        }
        let names = |value: &str| {
            let value = value.trim();
            value.eq_ignore_ascii_case(&repository.path)
                || repository.id.is_some_and(|id| id.to_string() == value)
        };
        if !names(project)
            || item_repository.is_some_and(|value| !names(value))
            || payload_repository.is_some_and(|value| !names(value))
        {
            return Err(
                "the item, its payload and the resolved project do not name the same project",
            );
        }
        Self::capture(
            WorkItemRef::new(tenant, repository, issue)?,
            Goal::from_v1(policy),
            POLICY_V1,
            &policy_hash(policy),
            attempt,
            connection_id,
        )
    }

    /// The binding of a run, read back from its input and checked against everything
    /// else the input froze: the item's key, the policy in the definition snapshot and
    /// the run itself. A binding that does not match is an error, never a run without
    /// a policy.
    pub fn from_run_input(
        run: Uuid,
        input: &serde_json::Value,
    ) -> Result<Option<Self>, &'static str> {
        // A work contract (ADR 0023) is a record this build does not run. A run that
        // carries one is refused by every reader, so none reads it as legacy.
        if input.get(crate::work_contract::RUN_INPUT_KEY).is_some() {
            return Err(crate::work_contract::NOT_RUN);
        }
        let Some(value) = input.get("deliveryBinding") else {
            return Ok(None);
        };
        if input.get("completionSnapshot").is_some() {
            return Err("a run carries one delivery contract, not two");
        }
        let stored: Self =
            serde_json::from_value(value.clone()).map_err(|_| "invalid delivery binding")?;
        stored.validate()?;
        if stored.attempt != run {
            return Err("the delivery binding belongs to another attempt");
        }
        let key = input
            .get("externalKey")
            .and_then(|v| v.as_str())
            .ok_or("missing source issue")?;
        let policy: orbit_domain::completion::GithubCompletionPolicy = input
            .pointer("/definition/workSource/completionPolicy")
            .cloned()
            .ok_or("the run has a delivery binding and no completion policy")
            .and_then(|policy| {
                serde_json::from_value(policy).map_err(|_| "invalid completion policy")
            })?;
        let expected = Self::freeze(
            stored.work.tenant,
            stored.work.repository.clone(),
            key,
            None,
            None,
            &policy,
            run,
            stored.connection_id,
        )?;
        if stored != expected {
            return Err("inconsistent delivery binding");
        }
        Ok(Some(stored))
    }
}

/// The version of the policy a binding's goal is read from: the work source's
/// `completionPolicy`, which is the version 1 policy document for both code hosts.
pub const POLICY_V1: &str = "v1";

/// The hash of a policy as stored, for [`DeliveryBinding::policy_hash`].
pub fn policy_hash(policy: &orbit_domain::completion::GithubCompletionPolicy) -> String {
    canonical_checksum(policy)
}

/// The delivery contract of one run, read from its input (#695). Every reader of a
/// run's contract goes through this, so a version 2 run is never mistaken for a run
/// without a policy by code that only knows version 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunContract {
    /// No frozen policy: a direct start, a source without a policy, or a run from
    /// before ADR 0019. Closed on how the process ended; never verified.
    Legacy,
    /// A version 1 GitHub snapshot (ADR 0019).
    V1(GithubCompletionSnapshot),
    /// A version 2 binding (ADR 0020).
    V2(Box<DeliveryBinding>),
}

impl RunContract {
    /// An input that carries a contract which does not parse, does not match its item
    /// or carries both records is an error. It is never `Legacy`.
    pub fn of_run(run: Uuid, input: &serde_json::Value) -> Result<Self, &'static str> {
        contract_version(input)?;
        if let Some(binding) = DeliveryBinding::from_run_input(run, input)? {
            return Ok(Self::V2(Box::new(binding)));
        }
        Ok(match GithubCompletionSnapshot::from_run_input(input)? {
            Some(snapshot) => Self::V1(snapshot),
            None => Self::Legacy,
        })
    }

    /// Whether the input names a contract at all, valid or not. For code that only
    /// needs to know that the legacy path does not apply.
    pub fn declared(input: &serde_json::Value) -> bool {
        input.get("deliveryBinding").is_some()
            || input.get("completionSnapshot").is_some()
            || input.get(crate::work_contract::RUN_INPUT_KEY).is_some()
    }
}

/// A change request and the revision it carries, as evidence of one attempt.
///
/// What a worker is told about the attempt it works for (#697): the digest it puts
/// on version 2 proposals, and the repository the attempt is bound to, so it can
/// refuse a write whose target resolves elsewhere before a reviewer is asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttemptRef {
    pub version: u8,
    pub attempt_digest: String,
    pub instance: CodeHost,
    pub repository_id: u64,
    /// The repository path as resolved when the attempt started.
    pub repository: String,
    pub connection_id: Uuid,
}

impl DeliveryBinding {
    pub fn attempt_ref(&self) -> Result<AttemptRef, &'static str> {
        let repository = &self.work.repository;
        Ok(AttemptRef {
            version: BINDING_VERSION,
            attempt_digest: self.attempt_digest(),
            instance: repository.instance.clone(),
            repository_id: repository
                .id
                .ok_or("a delivery binding needs the repository's stable id")?,
            repository: repository.path.clone(),
            connection_id: self.connection_id,
        })
    }
}

/// Version 2 evidence names what it is evidence of: the attempt's digest. A record
/// with another digest is not this attempt's, whatever numbers it carries. A merge
/// request IID or a pull request number alone identifies nothing: the same number
/// exists in every project and on every instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundChange {
    pub version: u8,
    pub attempt_digest: String,
    pub change: ChangeRequestRef,
    pub revision: Revision,
}

impl BoundChange {
    /// Whether this record can be credited to `binding`: recorded for that attempt,
    /// proposed to the bound repository from the same repository, into the policy's
    /// base branch from a branch under its prefix, with full object ids.
    pub fn belongs_to(&self, binding: &DeliveryBinding) -> Result<(), &'static str> {
        if self.version != BINDING_VERSION {
            return Err("unsupported evidence version");
        }
        if !binding.owns(&self.attempt_digest) {
            return Err("this evidence was recorded for another attempt");
        }
        if self.change.target.same(&binding.work.repository) != Sameness::Same {
            return Err("the change request is in another repository");
        }
        self.change.supported()?;
        let Goal::TestedChange {
            base_branch,
            head_prefix,
            ..
        } = &binding.goal
        else {
            return Err("this task declares no change request");
        };
        let revision = &self.revision;
        if &revision.base_ref != base_branch
            || !revision.head_ref.starts_with(head_prefix.as_str())
            || !branch_name(&revision.head_ref)
        {
            return Err("the change request is not on the branches the policy names");
        }
        if !valid_oid(&revision.base_sha) || !valid_oid(&revision.head_sha) {
            return Err("the revision is not a full object id");
        }
        Ok(())
    }
}

/// A version 1 record, read as shared identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V1Binding {
    /// GitHub, on the instance of the snapshot's connection, named by path. No
    /// stable id: version 1 never resolved one.
    pub work: WorkItemRef,
    pub goal: Goal,
    pub connection_id: Uuid,
}

impl V1Binding {
    /// `api_base` is the base URL of the snapshot's connection, read from the
    /// connection because version 1 did not store the instance. For a connection
    /// that exists and has no `baseUrl`, pass the connector's default
    /// (`https://api.github.com`). Pass `None` only when the connection is gone:
    /// which instance it pointed at cannot be known then, so no identity is
    /// produced.
    pub fn from_v1(
        tenant: Uuid,
        snapshot: &GithubCompletionSnapshot,
        api_base: Option<&str>,
    ) -> Result<Self, &'static str> {
        let base = api_base.ok_or("the connection of this version 1 record is gone")?;
        let instance = CodeHost::from_api_base(CodeHostKind::Github, base)?;
        let repository = RepositoryRef::new(instance, None, &snapshot.repository)?;
        Ok(Self {
            work: WorkItemRef::new(tenant, repository, snapshot.issue)?,
            goal: Goal::from_v1(&snapshot.policy),
            connection_id: snapshot.connection_id,
        })
    }
}

/// The basis of a stored run's evidence, from its input alone.
///
/// A run without a snapshot is legacy. A run with a valid version 1 snapshot is
/// version 1. A snapshot that does not parse is an error and never legacy, as in
/// ADR 0019: a corrupt record must not fall back to the unverified path silently.
pub fn evidence_basis(run_input: &serde_json::Value) -> Result<EvidenceBasis, &'static str> {
    if contract_version(run_input)? == Some(ContractVersion::V2) {
        return Err("a version 2 run is not old evidence");
    }
    Ok(match GithubCompletionSnapshot::from_run_input(run_input)? {
        Some(_) => EvidenceBasis::GithubV1,
        None => EvidenceBasis::Legacy,
    })
}

/// The contract version a run is held to, from its input. A run is held to exactly
/// one: an input that carries both records is refused, so neither can be used to
/// escape the other.
pub fn contract_version(
    run_input: &serde_json::Value,
) -> Result<Option<ContractVersion>, &'static str> {
    // A work contract (ADR 0023) is a record no code path of this build runs. A run
    // that carries one is refused here, so it is never read as a run without a policy.
    if run_input.get(crate::work_contract::RUN_INPUT_KEY).is_some() {
        return Err(crate::work_contract::NOT_RUN);
    }
    match (
        run_input.get("deliveryBinding").is_some(),
        run_input.get("completionSnapshot").is_some(),
    ) {
        (true, true) => Err("a run carries one delivery contract, not two"),
        (true, false) => Ok(Some(ContractVersion::V2)),
        (false, true) => Ok(Some(ContractVersion::V1)),
        (false, false) => Ok(None),
    }
}
