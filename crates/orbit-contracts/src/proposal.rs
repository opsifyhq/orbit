//! Immutable GitHub approval identity. Never include a patch, credentials or local paths.
use orbit_domain::{canonical_checksum, ApprovalMode, ToolPolicyRule};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GitProposal {
    pub version: u8,
    pub operation: String,
    pub connection_id: Uuid,
    pub repository: String,
    pub base: String,
    pub base_sha: String,
    pub branch: String,
    pub head: String,
    pub tree: String,
    pub paths: Vec<String>,
    pub arguments_hash: String,
    pub policy_hash: String,
    pub dispatched_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConsumeProposal {
    pub execution_id: Uuid,
    pub digest: String,
}

pub fn policy_hash(
    version: Uuid,
    level: u8,
    mode: ApprovalMode,
    rules: &[ToolPolicyRule],
    config: &Value,
) -> String {
    canonical_checksum(&(version, level, mode, rules, config))
}

pub fn valid_oid(id: &str) -> bool {
    id.len() == 40
        && id
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
        && id.bytes().any(|c| c != b'0')
}

pub fn branch_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && s != "HEAD"
        && !s.starts_with('-')
        && !s.starts_with("refs/")
        && !s.contains("..")
        && s.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && !part.ends_with(".lock")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

impl GitProposal {
    pub fn digest(&self) -> String {
        canonical_checksum(self)
    }
    pub fn review_comment(&self) -> String {
        format!(
            "reviewed {}",
            if self.operation == "repo.commit" {
                &self.tree
            } else {
                &self.head
            }
        )
    }
    pub fn valid(&self) -> bool {
        self.version == 1
            && branch_name(&self.base)
            && branch_name(&self.branch)
            && self.repository.split('/').count() == 2
            && self.repository.split('/').all(|s| {
                !matches!(s, "" | "." | "..")
                    && s.len() <= 100
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            && [&self.head, &self.base_sha, &self.tree]
                .into_iter()
                .all(|s| valid_oid(s))
            && [&self.arguments_hash, &self.policy_hash]
                .into_iter()
                .all(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            && self.paths.len() <= 128
            && self.paths.iter().all(|p| {
                !p.is_empty()
                    && !p.starts_with('/')
                    && p.len() <= 512
                    && !p.chars().any(char::is_control)
                    && !p.split('/').any(|s| s == "..")
            })
            && match self.operation.as_str() {
                "repo.commit" => !self.paths.is_empty(),
                "repo.push" | "pulls.create" => self.base != self.branch,
                _ => false,
            }
            && serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= 32768)
    }

    /// Missing metadata on pre-upgrade GitHub requests is unsafe to approve.
    pub fn read(action: &Value) -> Result<Option<Self>, &'static str> {
        let op = action["capability"].as_str().unwrap_or_default();
        let targeted = match op {
            "repo.commit" | "repo.push" => {
                action["connector"] != "gitlab" && action["connector"] != "harness"
            }
            "pulls.create" => action["connector"] != "harness",
            _ => false,
        };
        if !targeted {
            return Ok(None);
        }
        let invalid = "GitHub write needs a complete, current review proposal";
        let p: Self = serde_json::from_value(action["proposal"].clone()).map_err(|_| invalid)?;
        let args = &action["arguments"];
        if !p.valid()
            || action["connector"] != "github"
            || p.operation != op
            || !args.is_object()
            || args.get("repository").is_some_and(|r| {
                !r.as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&p.repository))
            })
            || match op {
                "repo.commit" => !args["message"]
                    .as_str()
                    .is_some_and(|m| !m.trim().is_empty()),
                "repo.push" => args["branch"] != p.branch,
                "pulls.create" => {
                    args["head"] != p.branch
                        || args["base"].as_str().unwrap_or("main") != p.base
                        || !args["title"].as_str().is_some_and(|s| !s.trim().is_empty())
                        || match (args["owner"].as_str(), args["repo"].as_str()) {
                            (Some(o), Some(r)) => {
                                !format!("{o}/{r}").eq_ignore_ascii_case(&p.repository)
                            }
                            (None, None) => false,
                            _ => true,
                        }
                }
                _ => true,
            }
            || action["connectionId"] != p.connection_id.to_string()
            || action["argumentsTruncated"] != false
            || !serde_json::to_vec(args).is_ok_and(|bytes| bytes.len() <= 65536)
            || p.arguments_hash != canonical_checksum(args)
            || action["proposalDigest"] != p.digest()
            || action.get("consumedAt").is_some()
        {
            return Err(invalid);
        }
        Ok(Some(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn fail_closed_on_legacy_and_invalid_refs() {
        for name in [
            "",
            "../main",
            "refs/heads/main",
            "--all",
            "a:b",
            "a//b",
            "a.lock",
            "HEAD",
        ] {
            assert!(!branch_name(name))
        }
        assert!(branch_name("orbit/issue-12"));
        assert!(
            GitProposal::read(&json!({"connector":"github","capability":"repo.push"})).is_err()
        );
        assert_eq!(
            GitProposal::read(&json!({"connector":"gitlab","capability":"repo.push"})),
            Ok(None)
        );
        assert_eq!(GitProposal::read(&json!({"capability":"bash"})), Ok(None));
    }
}
