//! Command-line tools an agent or skill needs on its worker (ADR 0018, step 3).
//!
//! A requirement names tools by the slugs workers report (`orbit_contracts::
//! KNOWN_WORKER_TOOLS` must list exactly these). A worker claims an execution only when
//! it reported every tool the execution needs.

/// Slugs a requirement may name: the tools workers detect and report.
pub const WORKER_TOOL_SLUGS: &[&str] = &[
    "git", "curl", "gh", "glab", "rg", "jq", "yq", "nc", "kubectl", "helm", "tofu", "python3",
    "node", "cargo",
];

/// Most tools one agent or skill may require.
pub const MAX_REQUIRED_TOOLS: usize = 16;

/// Problems with a requirement list, one message per bad entry.
pub fn required_tools_issues(tools: &[String]) -> Vec<String> {
    let mut issues = Vec::new();
    if tools.len() > MAX_REQUIRED_TOOLS {
        issues.push(format!("at most {MAX_REQUIRED_TOOLS} required tools"));
    }
    for (index, tool) in tools.iter().enumerate() {
        if !WORKER_TOOL_SLUGS.contains(&tool.as_str()) {
            issues.push(format!(
                "'{tool}' is not a tool workers report (one of: {})",
                WORKER_TOOL_SLUGS.join(", ")
            ));
        } else if tools[..index].contains(tool) {
            issues.push(format!("'{tool}' is listed twice"));
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements_name_reportable_tools_once() {
        let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(required_tools_issues(&list(&["kubectl", "jq"])).is_empty());
        assert_eq!(
            required_tools_issues(&list(&["kubectl", "kubectl"])).len(),
            1
        );
        assert_eq!(required_tools_issues(&list(&["wget"])).len(), 1);
        assert_eq!(required_tools_issues(&list(&["git"; 17])).len(), 17);
    }

    /// The Skill and Agent Studio pickers list the same slugs, in the same order.
    #[test]
    fn web_picker_lists_the_same_slugs() {
        let source = include_str!("../../../apps/web/lib/worker-tools.ts");
        let start = source
            .find("export const REQUIRABLE_TOOLS")
            .expect("REQUIRABLE_TOOLS in apps/web/lib/worker-tools.ts");
        let block = &source[start..];
        let block = &block[..block.find("] as const").expect("end of REQUIRABLE_TOOLS")];
        let slugs: Vec<&str> = block
            .split("slug: \"")
            .skip(1)
            .map(|rest| &rest[..rest.find('"').unwrap()])
            .collect();
        assert_eq!(slugs, WORKER_TOOL_SLUGS);
    }
}
