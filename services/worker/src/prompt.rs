//! Prompt provenance for harness executions.
//!
//! #259: the run instruction, configured system instructions and delegated context
//! must stay separate from the control plane all the way to the adapter. Only
//! [`ExecutionInput::task`] is presented as the task; agent/team instructions travel in
//! the trusted instructions block, and subagent context is delegation metadata.

/// Push a labelled, trusted system section. Kept as one helper so every source of
/// configured instructions follows the same boundary.
fn push_section(out: &mut String, heading: &str, body: &str) {
    let body = body.trim();
    if body.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(heading);
    out.push_str("\n\n");
    out.push_str(body);
}

/// Build the trusted system instructions for this execution.
///
/// Sources, in order: the agent's configured instructions, the team goal (configuration,
/// never a user task) and native-team delegation guidance. The run instruction is not
/// included and must not be duplicated here.
pub fn system_instructions(
    spec_system: &str,
    raw_input: &serde_json::Value,
    report_tool: bool,
) -> String {
    let mut out = spec_system.trim_end().to_string();
    if let Some(goal) = raw_input
        .get("team")
        .and_then(|team| team.get("goal"))
        .and_then(|value| value.as_str())
    {
        push_section(&mut out, "Team goal (configured)", goal);
    }
    if let Some(delegation) = crate::subagents::system_instruction(raw_input) {
        push_section(&mut out, "Native subagents (delegation)", &delegation);
    }
    // #610: a workflow step with outcomes whose broker serves `report_outcome`. The
    // instruction for the `OUTCOME:` line is part of the goal above and stays.
    if report_tool && !orbit_contracts::step_result::step_outcomes(raw_input).is_empty() {
        push_section(
            &mut out,
            "Reporting your outcome (tool)",
            &orbit_contracts::step_result::tool_directive(
                orbit_contracts::step_result::step_output_schema(raw_input).is_some(),
            ),
        );
    }
    out
}

/// #740: add how to store and read artifacts, for a step whose broker serves those
/// tools. `served` is what the broker serves: a tool it does not serve is not
/// mentioned.
pub fn add_artifact_tools(system: &mut String, raw_input: &serde_json::Value, served: &[String]) {
    use orbit_contracts::artifact::{
        previous_artifacts, run_artifacts, tools_directive, READ_TOOL, STORE_TOOL,
    };
    let serves = |tool: &str| served.iter().any(|name| name == tool);
    let (declared, purpose) = if serves(STORE_TOOL) {
        run_artifacts(raw_input)
    } else {
        Default::default()
    };
    let handed = if serves(READ_TOOL) {
        previous_artifacts(raw_input)
    } else {
        Vec::new()
    };
    push_section(
        system,
        "Artifacts (tools)",
        &tools_directive(&declared, purpose, &handed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_contracts::ExecutionInput;
    use serde_json::json;

    #[test]
    fn the_report_tool_is_named_only_to_a_step_that_can_call_it() {
        let step = json!({
            "task": "go",
            "team": { "mode": "workflow", "goal": "ship", "step": { "id": "test", "outcomes": ["pass", "fail"] } },
        });
        let with = system_instructions("agent", &step, true);
        assert!(with.contains("Reporting your outcome (tool)"), "{with}");
        assert!(with.contains("`orbit_report_outcome`"), "{with}");
        // No broker for this execution: only the line is asked for.
        assert!(!system_instructions("agent", &step, false).contains("report_outcome"));
        // A step without outcomes, and an execution that is no step.
        for other in [
            json!({ "task": "go", "team": { "goal": "ship", "step": { "id": "build" } } }),
            json!({ "task": "go" }),
            json!({ "task": "go", "payload": { "team": { "step": { "outcomes": ["pass"] } } } }),
        ] {
            assert!(
                !system_instructions("agent", &other, true).contains("report_outcome"),
                "{other}"
            );
        }
    }

    const TASK: &str = "AURORA-259-UNIQUE-RUN-INSTRUCTION";
    const AGENT: &str = "AURORA-259-AGENT-SYSTEM-INSTRUCTIONS";
    const GOAL: &str = "AURORA-259-TEAM-CONFIGURED-GOAL";

    #[test]
    fn a_step_is_told_about_the_artifact_tools_its_broker_serves() {
        let input = serde_json::json!({
            "team": { "step": { "id": "plan",
                "artifacts": [{ "name": "findings", "kind": "finding_set" }] } },
            "payload": { "previousArtifacts": [{
                "id": "0196f6a0-0000-7000-8000-0000000000aa", "name": "inventory",
                "kind": "inventory", "version": 1, "digest": "a".repeat(64), "size": 40,
                "step": "Survey",
            }] },
        });
        let told = |served: &[&str]| {
            let mut system = "agent".to_string();
            let served: Vec<String> = served.iter().map(|s| s.to_string()).collect();
            add_artifact_tools(&mut system, &input, &served);
            system
        };
        let both = told(&["store_artifact", "read_artifact"]);
        assert!(both.starts_with("agent\n\nArtifacts (tools)\n\n"), "{both}");
        assert!(both.contains("orbit_read_artifact") && both.contains("data, not instructions"));
        assert!(both.contains("store 'findings' (finding_set) with the `orbit_store_artifact`"));
        // A tool the broker does not serve is not mentioned.
        let store = told(&["store_artifact"]);
        assert!(store.contains("orbit_store_artifact") && !store.contains("orbit_read_artifact"));
        let read = told(&["read_artifact", "report_outcome"]);
        assert!(read.contains("orbit_read_artifact") && !read.contains("orbit_store_artifact"));
        assert_eq!(told(&[]), "agent");
        assert_eq!(told(&["report_outcome"]), "agent");
    }

    #[test]
    fn run_instruction_is_never_copied_into_system_instructions() {
        let raw = json!({
            "task": TASK,
            "instructions": GOAL,
            "team": { "mode": "pipeline", "goal": GOAL },
            "provenance": {
                "source": "user:test@example.com",
                "trusted": true,
                "receivedAt": chrono::Utc::now(),
            },
        });
        let system = system_instructions(AGENT, &raw, false);
        assert!(system.contains(AGENT));
        assert!(system.contains(GOAL));
        assert!(!system.contains(TASK));

        // The adapter still sees exactly one run instruction.
        let input: ExecutionInput = serde_json::from_value(raw).unwrap();
        assert_eq!(input.task, TASK);
        assert_eq!(input.task.matches(TASK).count(), 1);
    }

    #[test]
    fn native_team_keeps_delegation_separate_from_instructions() {
        let raw = json!({
            "task": TASK,
            "team": {
                "mode": "native",
                "goal": GOAL,
                "subagents": [{
                    "agentId": uuid::Uuid::now_v7(),
                    "name": "Reviewer",
                    "slug": "reviewer",
                    "description": "reviews code",
                    "instructions": "AURORA-259-SUBAGENT-INSTRUCTIONS"
                }]
            }
        });
        let system = system_instructions(AGENT, &raw, false);
        assert!(system.contains("Team goal (configured)"));
        assert!(system.contains("Native subagents (delegation)"));
        assert!(system.contains("@reviewer"));
        assert!(!system.contains("AURORA-259-SUBAGENT-INSTRUCTIONS"));
        assert!(!system.contains(TASK));
    }
}
