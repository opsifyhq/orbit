//! Materialize OpenCode-native subagents for a native Agent Team execution.
//!
//! The primary agent runs in one harness process; the remaining team agents become
//! project-local OpenCode subagents under `.opencode/agents`.

use std::collections::BTreeMap;
use std::path::Path;

use orbit_domain::AutonomyLevel;
use serde_json::Value;
use uuid::Uuid;

fn slug(value: &str) -> String {
    let mut out = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else if matches!(character, '-' | '_' | ' ') && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Primary-agent system instruction describing available native subagents.
pub fn system_instruction(input: &Value) -> Option<String> {
    let team = input.get("team")?;
    if team.get("mode").and_then(Value::as_str) != Some("native") {
        return None;
    }
    let subagents = team.get("subagents").and_then(Value::as_array)?;
    if subagents.is_empty() {
        return None;
    }
    let mut instruction = String::from(
        "You are the primary agent of an ORBIT Agent Team. Delegate specialist work to the following OpenCode subagents using the task/subagent tool. Do not do all specialist work yourself.\n\n",
    );
    for subagent in subagents {
        let name = subagent
            .get("slug")
            .and_then(Value::as_str)
            .or_else(|| subagent.get("name").and_then(Value::as_str))
            .unwrap_or("subagent");
        let description = subagent
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("specialist subagent");
        instruction.push_str(&format!("- @{name}: {description}\n"));
    }
    instruction.push_str(
        "\nUse their feedback to decide the next task and repeat until the team goal is complete and verified.\n",
    );
    Some(instruction)
}

/// The worker profile's web-tool switches, as they apply to the whole run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebTools {
    pub search: bool,
    pub fetch: bool,
}

/// The agent-level denials for the web tools the profile switches off.
///
/// The profile's switch is written as a global `webfetch`/`websearch` deny in
/// `opencode.json`, but an agent's own rules are merged over the global ones and the
/// last matching rule decides, so the `*` allow a subagent needs would re-open them
/// (#451). The denials are therefore repeated in every subagent, after any allow.
fn web_denials(web: WebTools) -> String {
    let mut rules = String::new();
    for (tool, allowed) in [("webfetch", web.fetch), ("websearch", web.search)] {
        if !allowed {
            rules.push_str(&format!("  - action: {tool}\n"));
            rules.push_str("    resource: \"*\"\n");
            rules.push_str("    effect: deny\n");
        }
    }
    rules
}

/// Returns the materialized subagent names.
pub async fn materialize(
    input: &Value,
    workspace: &Path,
    models: &BTreeMap<Uuid, String>,
    autonomy: AutonomyLevel,
    web: WebTools,
    connector_tools: &[(String, String)],
) -> anyhow::Result<Vec<String>> {
    let Some(team) = input.get("team") else {
        return Ok(Vec::new());
    };
    if team.get("mode").and_then(Value::as_str) != Some("native") {
        return Ok(Vec::new());
    }
    let Some(subagents) = team.get("subagents").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    if subagents.is_empty() {
        return Ok(Vec::new());
    }
    let directory = std::path::Path::new(".opencode/agents");
    let mut names = Vec::new();
    for subagent in subagents {
        let name = subagent
            .get("slug")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .or_else(|| subagent.get("name").and_then(Value::as_str))
            .unwrap_or("subagent");
        let file = slug(name);
        if file.is_empty() {
            continue;
        }
        let description = subagent
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("ORBIT team subagent");
        let instructions = subagent
            .get("instructions")
            .and_then(Value::as_str)
            .unwrap_or("You are a specialist subagent.");
        // A subagent whose agent has a model of its own gets it (`model:` below, from
        // the models the control plane resolved for this run's subagents). Any other
        // subagent inherits the primary agent's model and provider.
        let mut document = String::from("---\n");
        document.push_str(&format!(
            "description: {}\n",
            serde_json::to_string(description).unwrap_or_else(|_| "\"subagent\"".into())
        ));
        document.push_str("mode: subagent\n");
        // A subagent uses its own permission set. Without one, OpenCode stops at its
        // interactive default and the child never gets shell/edit/write, even when the
        // primary is L4. The ORBIT policy plugin still checks every call; these rules only
        // let the child reach that hook.
        let mut rules = String::new();
        if autonomy >= AutonomyLevel::AUTONOMOUS {
            rules.push_str("  - action: \"*\"\n");
            rules.push_str("    resource: \"*\"\n");
            rules.push_str("    effect: allow\n");
        } else if autonomy <= AutonomyLevel::RECOMMEND {
            rules.push_str("  - action: \"*\"\n");
            rules.push_str("    resource: \"*\"\n");
            rules.push_str("    effect: allow\n");
            rules.push_str("  - action: edit\n");
            rules.push_str("    resource: \"*\"\n");
            rules.push_str("    effect: deny\n");
            rules.push_str("  - action: shell\n");
            rules.push_str("    resource: \"*\"\n");
            rules.push_str("    effect: deny\n");
        }
        // Last, so no allow above can override them.
        rules.push_str(&web_denials(web));
        // Per-agent connector scope: OpenCode actions for ORBIT MCP tools are
        // `orbit_<tool>`. Allow this subagent's own bindings (and shared team
        // connections), deny every other binding served in this execution. The
        // primary agent's root rule denies tools outside its own bindings, so the
        // allow here is what restores this subagent's own tools after it.
        if let Some(allowed) = subagent
            .get("allowedToolPrefixes")
            .and_then(Value::as_array)
        {
            let allowed: std::collections::BTreeSet<&str> =
                allowed.iter().filter_map(Value::as_str).collect();
            for (tool_name, prefix) in connector_tools {
                let effect = if allowed.contains(prefix.as_str()) {
                    "allow"
                } else {
                    "deny"
                };
                rules.push_str(&format!(
                    "  - action: orbit_{tool_name}\n    resource: \"*\"\n    effect: {effect}\n"
                ));
            }
        }
        if !rules.is_empty() {
            document.push_str("permissions:\n");
            document.push_str(&rules);
        }
        if let Some(model) = subagent
            .get("agentId")
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Uuid>().ok())
            .and_then(|id| models.get(&id))
        {
            document.push_str(&format!("model: {model}\n"));
        }
        document.push_str("---\n\n");
        document.push_str(instructions);
        document.push('\n');
        // Never through a symlink the repository shipped at `.opencode` or below.
        orbit_harness::paths::write_workspace_file(
            workspace,
            directory.join(format!("{file}.md")),
            document,
        )
        .map_err(|error| anyhow::anyhow!("could not write subagent {file}: {error}"))?;
        names.push(file);
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WEB_ON: WebTools = WebTools {
        search: true,
        fetch: true,
    };

    #[tokio::test]
    async fn writes_subagent_model_by_agent_id() {
        let agent_id = Uuid::now_v7();
        let dir = std::env::temp_dir().join(format!("orbit-subagents-{}", Uuid::now_v7()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let input = json!({
            "team": {
                "mode": "native",
                "subagents": [{
                    "agentId": agent_id,
                    "name": "Docs agent",
                    "description": "writes docs",
                    "instructions": "Be precise."
                }]
            }
        });
        let models = BTreeMap::from([(agent_id, "corp/docs-model".to_string())]);
        materialize(
            &input,
            &dir,
            &models,
            AutonomyLevel::AUTONOMOUS,
            WEB_ON,
            &[],
        )
        .await
        .unwrap();
        let body = tokio::fs::read_to_string(dir.join(".opencode/agents/docs-agent.md"))
            .await
            .unwrap();
        assert!(body.contains("model: corp/docs-model"));
        assert!(body.contains("permissions:"));
        assert!(body.contains("effect: allow"));
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn subagents_do_not_receive_primary_instructions() {
        let dir = std::env::temp_dir().join(format!("orbit-subagents-{}", Uuid::now_v7()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let primary = "AURORA-259-PRIMARY-AGENT-INSTRUCTIONS";
        let own = "AURORA-259-SUBAGENT-OWN-INSTRUCTIONS";
        let input = json!({
            "task": "AURORA-259-RUN-INSTRUCTION",
            "team": {
                "mode": "native",
                "goal": primary,
                "primaryInstructions": primary,
                "subagents": [{
                    "agentId": Uuid::now_v7(),
                    "slug": "reviewer",
                    "name": "Reviewer",
                    "description": "reviews code",
                    "instructions": own
                }]
            }
        });
        materialize(
            &input,
            &dir,
            &BTreeMap::new(),
            AutonomyLevel::AUTONOMOUS,
            WEB_ON,
            &[],
        )
        .await
        .unwrap();
        let body = tokio::fs::read_to_string(dir.join(".opencode/agents/reviewer.md"))
            .await
            .unwrap();
        assert!(body.contains(own));
        assert!(!body.contains(primary));
        assert!(!body.contains("AURORA-259-RUN-INSTRUCTION"));

        let delegation = system_instruction(&input).unwrap();
        assert!(delegation.contains("@reviewer"));
        assert!(!delegation.contains(primary));
        assert!(!delegation.contains(own));
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
    #[tokio::test]
    async fn subagent_permissions_follow_autonomy() {
        let dir = std::env::temp_dir().join(format!("orbit-subagents-{}", Uuid::now_v7()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let input = json!({
            "team": {
                "mode": "native",
                "subagents": [{ "slug": "worker", "name": "Worker" }]
            }
        });
        materialize(
            &input,
            &dir,
            &BTreeMap::new(),
            AutonomyLevel::AUTONOMOUS,
            WEB_ON,
            &[],
        )
        .await
        .unwrap();
        let high = tokio::fs::read_to_string(dir.join(".opencode/agents/worker.md"))
            .await
            .unwrap();
        assert!(high.contains("action: \"*\""));
        assert!(!high.contains("effect: deny"));

        materialize(
            &input,
            &dir,
            &BTreeMap::new(),
            AutonomyLevel::RECOMMEND,
            WEB_ON,
            &[],
        )
        .await
        .unwrap();
        let low = tokio::fs::read_to_string(dir.join(".opencode/agents/worker.md"))
            .await
            .unwrap();
        assert!(low.contains("action: edit"));
        assert!(low.contains("action: shell"));
        assert!(low.contains("effect: deny"));
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
    #[tokio::test]
    async fn subagent_frontmatter_allows_only_its_own_connector_tools() {
        let dir = std::env::temp_dir().join(format!("orbit-subagents-{}", Uuid::now_v7()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let input = json!({
            "team": {
                "mode": "native",
                "subagents": [{
                    "slug": "prod-helper",
                    "name": "Prod helper",
                    "description": "reads prod",
                    "allowedToolPrefixes": ["kubernetes_prod"]
                }]
            }
        });
        let tools = vec![
            (
                "kubernetes_prod_pods_list".to_string(),
                "kubernetes_prod".to_string(),
            ),
            (
                "kubernetes_prod_pods_get".to_string(),
                "kubernetes_prod".to_string(),
            ),
            (
                "kubernetes_staging_pods_list".to_string(),
                "kubernetes_staging".to_string(),
            ),
            ("github_issues_list".to_string(), "github".to_string()),
        ];
        materialize(
            &input,
            &dir,
            &BTreeMap::new(),
            AutonomyLevel::AUTONOMOUS,
            WEB_ON,
            &tools,
        )
        .await
        .unwrap();
        let body = tokio::fs::read_to_string(dir.join(".opencode/agents/prod-helper.md"))
            .await
            .unwrap();
        let front = body.split("---").nth(1).unwrap();
        for tool in ["kubernetes_prod_pods_list", "kubernetes_prod_pods_get"] {
            assert!(
                front.contains(&format!(
                    "  - action: orbit_{tool}\n    resource: \"*\"\n    effect: allow\n"
                )),
                "{front}"
            );
        }
        for tool in ["kubernetes_staging_pods_list", "github_issues_list"] {
            assert!(
                front.contains(&format!(
                    "  - action: orbit_{tool}\n    resource: \"*\"\n    effect: deny\n"
                )),
                "{front}"
            );
        }
        assert!(!front.contains("orbit_kubernetes_staging_*"), "{front}");
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    /// #451: a subagent's own `*` allow must not re-open a web tool the profile forbids.
    #[tokio::test]
    async fn subagents_repeat_the_profile_web_denials_after_any_allow() {
        let input = json!({
            "team": {
                "mode": "native",
                "subagents": [{ "slug": "worker", "name": "Worker" }]
            }
        });
        let off = WebTools {
            search: false,
            fetch: false,
        };
        for autonomy in [
            AutonomyLevel::OBSERVE,
            AutonomyLevel::RECOMMEND,
            AutonomyLevel::from_level(3).unwrap(),
            AutonomyLevel::AUTONOMOUS,
        ] {
            let dir = std::env::temp_dir().join(format!("orbit-subagents-{}", Uuid::now_v7()));
            tokio::fs::create_dir_all(&dir).await.unwrap();
            materialize(&input, &dir, &BTreeMap::new(), autonomy, off, &[])
                .await
                .unwrap();
            let body = tokio::fs::read_to_string(dir.join(".opencode/agents/worker.md"))
                .await
                .unwrap();
            let front = body.split("---").nth(1).unwrap();
            for tool in ["webfetch", "websearch"] {
                let deny = format!("  - action: {tool}\n    resource: \"*\"\n    effect: deny\n");
                let at = front
                    .find(&deny)
                    .unwrap_or_else(|| panic!("{tool} is not denied at {autonomy:?}: {front}"));
                assert!(
                    front.rfind("effect: allow").is_none_or(|allow| allow < at),
                    "an allow follows the {tool} denial at {autonomy:?}: {front}"
                );
            }
            assert_eq!(front.matches("permissions:").count(), 1, "{front}");

            // Only the tool that is switched off is denied.
            let fetch_only = WebTools {
                search: false,
                fetch: true,
            };
            materialize(&input, &dir, &BTreeMap::new(), autonomy, fetch_only, &[])
                .await
                .unwrap();
            let body = tokio::fs::read_to_string(dir.join(".opencode/agents/worker.md"))
                .await
                .unwrap();
            assert!(body.contains("action: websearch"), "{body}");
            assert!(!body.contains("action: webfetch"), "{body}");
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
    }
}
