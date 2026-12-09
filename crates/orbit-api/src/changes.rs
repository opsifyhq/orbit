//! Change lifecycle helpers (#86): line diffs, the review gate and the snapshots that
//! proposals and versions are compared as.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};
use utoipa::ToSchema;

use orbit_domain::AgentDefinition;
use orbit_security::{AuthContext, AuthMethod};
use orbit_store::{Agent, AgentVersion, ChangeReviewPolicy, Skill, SkillVersion};

use crate::error::ApiError;
use crate::state::AppState;

/// A side larger than this is not diffed line by line.
pub const MAX_DIFF_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    /// `equal`, `insert` or `delete`.
    pub op: &'static str,
    pub text: String,
    /// 1-based line number on the old side (absent for inserts).
    pub old_line: Option<u32>,
    /// 1-based line number on the new side (absent for deletes).
    pub new_line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffFile {
    pub path: String,
    /// `added`, `removed`, `modified` or `unchanged`.
    pub status: &'static str,
    pub additions: u32,
    pub deletions: u32,
    /// Lines of the file; empty when `tooLarge`.
    pub lines: Vec<DiffLine>,
    /// One side exceeds the diff limit; only the status is reported.
    pub too_large: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChangeDiff {
    /// What the left side is, for example `version 3`.
    pub from_label: String,
    /// What the right side is, for example `proposal` or `version 5`.
    pub to_label: String,
    pub additions: u32,
    pub deletions: u32,
    pub files: Vec<DiffFile>,
}

/// A comparable snapshot: path → text. Agents have one file (`agent.yaml`); skills have
/// `SKILL.md`, their bundled files and a `skill.yaml` with the name and description.
pub type Snapshot = Vec<(String, String)>;

pub fn diff_snapshots(
    from_label: &str,
    from: &Snapshot,
    to_label: &str,
    to: &Snapshot,
) -> ChangeDiff {
    let paths: BTreeSet<&str> = from
        .iter()
        .chain(to.iter())
        .map(|(path, _)| path.as_str())
        .collect();
    let find = |snapshot: &'_ Snapshot, path: &str| {
        snapshot
            .iter()
            .find(|(candidate, _)| candidate == path)
            .map(|(_, text)| text.clone())
    };
    // Put the main file first, then the rest in path order.
    let mut ordered: Vec<&str> = paths.into_iter().collect();
    ordered.sort_by_key(|path| {
        let rank = match *path {
            "agent.yaml" | "skill.yaml" => 0,
            "SKILL.md" => 1,
            _ => 2,
        };
        (rank, *path)
    });
    let mut files = Vec::new();
    let (mut additions, mut deletions) = (0, 0);
    for path in ordered {
        let file = diff_file(path, find(from, path), find(to, path));
        additions += file.additions;
        deletions += file.deletions;
        files.push(file);
    }
    ChangeDiff {
        from_label: from_label.to_string(),
        to_label: to_label.to_string(),
        additions,
        deletions,
        files,
    }
}

fn diff_file(path: &str, old: Option<String>, new: Option<String>) -> DiffFile {
    let status = match (&old, &new) {
        (None, Some(_)) => "added",
        (Some(_), None) => "removed",
        (Some(a), Some(b)) if a == b => "unchanged",
        _ => "modified",
    };
    let old = old.unwrap_or_default();
    let new = new.unwrap_or_default();
    if old.len() > MAX_DIFF_BYTES || new.len() > MAX_DIFF_BYTES {
        return DiffFile {
            path: path.to_string(),
            status,
            additions: 0,
            deletions: 0,
            lines: Vec::new(),
            too_large: true,
        };
    }
    let diff = TextDiff::from_lines(&old, &new);
    let mut lines = Vec::new();
    let (mut additions, mut deletions) = (0, 0);
    for change in diff.iter_all_changes() {
        let op = match change.tag() {
            ChangeTag::Equal => "equal",
            ChangeTag::Insert => {
                additions += 1;
                "insert"
            }
            ChangeTag::Delete => {
                deletions += 1;
                "delete"
            }
        };
        let text = change.value();
        lines.push(DiffLine {
            op,
            text: text.strip_suffix('\n').unwrap_or(text).to_string(),
            old_line: change.old_index().map(|index| index as u32 + 1),
            new_line: change.new_index().map(|index| index as u32 + 1),
        });
    }
    DiffFile {
        path: path.to_string(),
        status,
        additions,
        deletions,
        lines,
        too_large: false,
    }
}

// ---- snapshots -------------------------------------------------------------------------

/// The definition of an agent version, with the agent's current name and labels. Stored
/// YAML is used when present; older rows are rendered from the spec.
pub fn agent_version_definition(
    agent: &Agent,
    version: &AgentVersion,
) -> Result<AgentDefinition, ApiError> {
    if !version.definition_yaml.trim().is_empty() {
        if let Ok(definition) = AgentDefinition::from_yaml(&version.definition_yaml) {
            return Ok(definition);
        }
    }
    let spec = serde_json::from_value(version.spec.clone())
        .map_err(|error| ApiError::internal(format!("stored agent spec is invalid: {error}")))?;
    Ok(AgentDefinition {
        api_version: orbit_domain::AGENT_API_VERSION.into(),
        kind: orbit_domain::AGENT_KIND.into(),
        metadata: orbit_domain::AgentMetadata {
            name: agent.name.clone(),
            description: agent.description.clone(),
            labels: serde_json::from_value(agent.labels.clone()).unwrap_or_default(),
        },
        spec,
    })
}

/// The agent's name, description and labels as they are now. They are edited in place
/// (not versioned, not reviewed), so restores and approvals keep them instead of bringing
/// back the values stored with an older version or proposal.
pub fn current_metadata(agent: &Agent) -> orbit_domain::AgentMetadata {
    orbit_domain::AgentMetadata {
        name: agent.name.clone(),
        description: agent.description.clone(),
        labels: serde_json::from_value(agent.labels.clone()).unwrap_or_default(),
    }
}

pub fn agent_snapshot(definition: &AgentDefinition) -> Snapshot {
    vec![(
        "agent.yaml".into(),
        definition.to_yaml().unwrap_or_default(),
    )]
}

/// The content of a skill at one point: stored skill, version or proposal.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillContent {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content: String,
    #[serde(default)]
    pub files: serde_json::Value,
    /// Command-line tools the skill needs (ADR 0018).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_tools: Vec<String>,
}

impl From<&Skill> for SkillContent {
    fn from(skill: &Skill) -> Self {
        Self {
            name: skill.name.clone(),
            description: skill.description.clone(),
            content: skill.content.clone(),
            files: skill.files.clone(),
            required_tools: skill.required_tools.clone(),
        }
    }
}

impl From<&SkillVersion> for SkillContent {
    fn from(version: &SkillVersion) -> Self {
        Self {
            name: version.name.clone(),
            description: version.description.clone(),
            content: version.content.clone(),
            files: version.files.clone(),
            required_tools: version.required_tools.clone(),
        }
    }
}

impl SkillContent {
    pub fn change(&self) -> orbit_store::SkillChange<'_> {
        orbit_store::SkillChange {
            name: Some(self.name.as_str()),
            description: Some(self.description.as_str()),
            content: Some(self.content.as_str()),
            files: Some(&self.files),
            required_tools: Some(&self.required_tools),
        }
    }
}

pub fn skill_snapshot(skill: &SkillContent) -> Snapshot {
    let mut snapshot = vec![
        ("skill.yaml".to_string(), {
            let mut yaml = format!(
                "name: {}\ndescription: {}\n",
                yaml_scalar(&skill.name),
                yaml_scalar(&skill.description)
            );
            if !skill.required_tools.is_empty() {
                yaml.push_str(&format!(
                    "requiredTools: {}\n",
                    yaml_scalar(&skill.required_tools.join(" "))
                ));
            }
            yaml
        }),
        ("SKILL.md".to_string(), skill.content.clone()),
    ];
    if let Some(files) = skill.files.as_object() {
        for (path, value) in files {
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            snapshot.push((path.clone(), text));
        }
    }
    snapshot
}

fn yaml_scalar(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

// ---- review gate -----------------------------------------------------------------------

/// Whether this caller must submit changes to agent definitions and skill content as
/// proposals under the organization's policy.
pub fn review_required_for(policy: &ChangeReviewPolicy, auth: &AuthContext) -> bool {
    match policy.mode.as_str() {
        "all" => true,
        "api_tokens" => auth.method == AuthMethod::ApiToken,
        _ => false,
    }
}

/// Refuses a direct change when the policy requires review for this caller. Every write
/// path that changes an agent definition or skill content calls this.
pub async fn require_direct_change(
    state: &AppState,
    auth: &AuthContext,
    what: &str,
) -> Result<(), ApiError> {
    let policy = state.store.get_change_review_policy(auth.org_id).await?;
    if review_required_for(&policy, auth) {
        return Err(ApiError::new(
            axum::http::StatusCode::FORBIDDEN,
            "review_required",
            format!(
                "this organization requires review for changes to {what}: submit the change as a proposal instead"
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_reports_lines_and_counts() {
        let from: Snapshot = vec![("agent.yaml".into(), "a\nb\nc\n".into())];
        let to: Snapshot = vec![
            ("agent.yaml".into(), "a\nB\nc\nd\n".into()),
            ("extra.txt".into(), "new\n".into()),
        ];
        let diff = diff_snapshots("version 1", &from, "proposal", &to);
        assert_eq!(diff.additions, 3);
        assert_eq!(diff.deletions, 1);
        assert_eq!(diff.files[0].path, "agent.yaml");
        assert_eq!(diff.files[0].status, "modified");
        assert_eq!(diff.files[1].status, "added");
        let ops: Vec<&str> = diff.files[0].lines.iter().map(|line| line.op).collect();
        assert_eq!(ops, ["equal", "delete", "insert", "equal", "insert"]);
        assert_eq!(diff.files[0].lines[2].new_line, Some(2));
        assert_eq!(diff.files[0].lines[1].old_line, Some(2));
    }

    #[test]
    fn large_files_are_not_diffed() {
        let big = "x\n".repeat(MAX_DIFF_BYTES);
        let diff = diff_snapshots(
            "a",
            &vec![("f".into(), big.clone())],
            "b",
            &vec![("f".into(), format!("{big}y\n"))],
        );
        assert!(diff.files[0].too_large);
        assert!(diff.files[0].lines.is_empty());
        assert_eq!(diff.files[0].status, "modified");
    }

    #[test]
    fn skill_snapshot_lists_metadata_content_and_files() {
        let skill = SkillContent {
            name: "Deploy".into(),
            description: "Ship it: carefully".into(),
            content: "---\nname: deploy\n---\nbody\n".into(),
            files: serde_json::json!({ "scripts/run.sh": "echo hi\n" }),
            required_tools: vec!["kubectl".into()],
        };
        let snapshot = skill_snapshot(&skill);
        let paths: Vec<&str> = snapshot.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(paths, ["skill.yaml", "SKILL.md", "scripts/run.sh"]);
        assert!(snapshot[0].1.contains("\"Ship it: carefully\""));
        assert!(snapshot[0].1.contains("requiredTools: \"kubectl\""));
    }

    #[test]
    fn policy_modes() {
        let auth = |method| AuthContext {
            user_id: uuid::Uuid::nil(),
            org_id: uuid::Uuid::nil(),
            email: String::new(),
            display_name: String::new(),
            role: orbit_domain::UserRole::Owner,
            method,
            scopes: Vec::new(),
            token_id: None,
        };
        let mut policy = ChangeReviewPolicy::default();
        assert!(!review_required_for(&policy, &auth(AuthMethod::ApiToken)));
        policy.mode = "api_tokens".into();
        assert!(review_required_for(&policy, &auth(AuthMethod::ApiToken)));
        assert!(!review_required_for(&policy, &auth(AuthMethod::Oidc)));
        policy.mode = "all".into();
        assert!(review_required_for(&policy, &auth(AuthMethod::Dev)));
    }
}
