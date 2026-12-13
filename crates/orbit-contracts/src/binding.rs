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
}

/// A change request and the revision it carries, as evidence of one attempt.
///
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
