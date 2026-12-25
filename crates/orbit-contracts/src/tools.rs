//! Command-line tools a worker reports having (ADR 0018).
//!
//! A worker looks for these binaries on its `PATH` once at startup and reports the ones
//! it finds, with their versions, on every heartbeat. Operators see what each worker can
//! run, and a worker only claims runs whose required tools (the agent's `requiredTools`
//! plus those its skills declare) it reported. Slugs are stable identifiers.

use serde::{Deserialize, Serialize};

/// A tool a worker can recognise: the binary to look for and how to ask its version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownWorkerTool {
    pub slug: &'static str,
    pub binary: &'static str,
    /// Arguments that print the version without touching the network or any state.
    pub version_args: &'static [&'static str],
}

/// Tools workers look for. Adding one here is enough for workers to report it.
pub const KNOWN_WORKER_TOOLS: &[KnownWorkerTool] = &[
    KnownWorkerTool {
        slug: "git",
        binary: "git",
        version_args: &["--version"],
    },
    KnownWorkerTool {
        slug: "curl",
        binary: "curl",
        version_args: &["--version"],
    },
    KnownWorkerTool {
        slug: "gh",
        binary: "gh",
        version_args: &["--version"],
    },
    KnownWorkerTool {
        slug: "glab",
        binary: "glab",
        version_args: &["--version"],
    },
    KnownWorkerTool {
        slug: "rg",
        binary: "rg",
        version_args: &["--version"],
    },
    KnownWorkerTool {
        slug: "jq",
        binary: "jq",
        version_args: &["--version"],
    },
    KnownWorkerTool {
        slug: "yq",
        binary: "yq",
        version_args: &["--version"],
    },
    // OpenBSD netcat has no version flag; its usage text names the release.
    KnownWorkerTool {
        slug: "nc",
        binary: "nc",
        version_args: &["-h"],
    },
    KnownWorkerTool {
        slug: "kubectl",
        binary: "kubectl",
        version_args: &["version", "--client"],
    },
    KnownWorkerTool {
        slug: "helm",
        binary: "helm",
        version_args: &["version", "--short"],
    },
    KnownWorkerTool {
        slug: "tofu",
        binary: "tofu",
        version_args: &["version"],
    },
    KnownWorkerTool {
        slug: "python3",
        binary: "python3",
        version_args: &["--version"],
    },
    KnownWorkerTool {
        slug: "node",
        binary: "node",
        version_args: &["--version"],
    },
    // The runtime of the `cargo-test-v1` check (#703): a worker reports it so that
    // readiness can say, before start, whether a required check can run there.
    KnownWorkerTool {
        slug: "cargo",
        binary: "cargo",
        version_args: &["--version"],
    },
];

/// The most tools one heartbeat may report. The API drops the rest.
pub const MAX_REPORTED_TOOLS: usize = 64;

/// One tool a worker found. `version` is absent when the tool did not print one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WorkerToolReport {
    pub slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// The first version number in a tool's output: `git version 2.39.5` → `2.39.5`,
/// `jq-1.6` → `1.6`, `Client Version: v1.31.0` → `1.31.0`. Needs at least one dot, so
/// `x86_64` is skipped.
pub fn parse_tool_version(output: &str) -> Option<String> {
    let chars: Vec<char> = output.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let starts = chars[index].is_ascii_digit()
            && (index == 0 || !(chars[index - 1].is_ascii_digit() || chars[index - 1] == '.'));
        if starts {
            let mut end = index;
            while end < chars.len() && (chars[end].is_ascii_digit() || chars[end] == '.') {
                end += 1;
            }
            let candidate: String = chars[index..end].iter().collect();
            let candidate = candidate.trim_end_matches('.');
            if candidate.contains('.') && !candidate.contains("..") {
                return Some(candidate.to_string());
            }
            index = end;
        } else {
            index += 1;
        }
    }
    None
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 40
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 40
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
}

/// What the API keeps from a worker's report: well-formed slugs, each once, in order, at
/// most [`MAX_REPORTED_TOOLS`]. A malformed version is dropped, not the tool. Unknown
/// slugs are kept so a newer worker can report tools this API does not list yet.
pub fn sanitize_tool_reports(reports: &[WorkerToolReport]) -> Vec<WorkerToolReport> {
    let mut kept: Vec<WorkerToolReport> = Vec::new();
    for report in reports {
        let slug = report.slug.trim();
        if !valid_slug(slug) || kept.iter().any(|existing| existing.slug == slug) {
            continue;
        }
        kept.push(WorkerToolReport {
            slug: slug.to_string(),
            version: report
                .version
                .as_deref()
                .map(str::trim)
                .filter(|version| valid_version(version))
                .map(str::to_string),
        });
        if kept.len() == MAX_REPORTED_TOOLS {
            break;
        }
    }
    kept
}

/// How much a catalog tool can do on its own (ADR 0018). Installers allow `utility` tools
/// by default; `infrastructure` tools only when they opt in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkerToolRisk {
    /// Local data processing, no network or credentials of its own.
    Utility,
    /// Changes clusters or cloud resources when given a credential.
    Infrastructure,
}

impl WorkerToolRisk {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Utility => "utility",
            Self::Infrastructure => "infrastructure",
        }
    }
}

/// A tool a worker profile can add (ADR 0018, step 2). The binaries come from the
/// `orbit-worker-tools` image, pinned and checksum-verified at build time; the version
/// here must match `versions.json` (`workerTools`), which the image build uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogWorkerTool {
    pub slug: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub version: &'static str,
    pub license: &'static str,
    pub risk: WorkerToolRisk,
    /// Binaries the tool puts on `PATH`.
    pub binaries: &'static [&'static str],
    /// A `commandRegex` worth requiring approval for, offered when the tool is added.
    pub suggested_approval_regex: Option<&'static str>,
}

/// The tools a profile can pick. Only static, self-contained binaries belong here: the
/// core tools (`git`, `curl`, `jq`, `rg`, `nc`) are installed in the harness images.
pub const WORKER_TOOL_CATALOG: &[CatalogWorkerTool] = &[
    CatalogWorkerTool {
        slug: "yq",
        name: "yq",
        description: "YAML, JSON and XML processor.",
        version: "4.54.3",
        license: "MIT",
        risk: WorkerToolRisk::Utility,
        binaries: &["yq"],
        suggested_approval_regex: None,
    },
    CatalogWorkerTool {
        slug: "kubectl",
        name: "kubectl",
        description: "Kubernetes command-line client.",
        version: "1.37.3",
        license: "Apache-2.0",
        risk: WorkerToolRisk::Infrastructure,
        binaries: &["kubectl"],
        suggested_approval_regex: Some(
            r"\bkubectl\s(.*\b(apply|create|delete|patch|replace|scale|autoscale|expose|drain|cordon|uncordon|edit|rollout)\b|(.*\s)?(run|exec|label|annotate|taint|set|cp)\s)",
        ),
    },
    CatalogWorkerTool {
        slug: "helm",
        name: "Helm",
        description: "Kubernetes package manager.",
        version: "4.3.3",
        license: "Apache-2.0",
        risk: WorkerToolRisk::Infrastructure,
        binaries: &["helm"],
        suggested_approval_regex: Some(
            r"\bhelm\s.*\b(install|upgrade|uninstall|delete|rollback)\b",
        ),
    },
    CatalogWorkerTool {
        slug: "tofu",
        name: "OpenTofu",
        description: "Infrastructure as code (Terraform-compatible).",
        version: "1.13.11",
        license: "MPL-2.0",
        risk: WorkerToolRisk::Infrastructure,
        binaries: &["tofu"],
        suggested_approval_regex: Some(r"\btofu\s.*\b(apply|destroy|import|state)\b"),
    },
];

/// Where launched workers find catalog tools. It comes first on `PATH`.
pub const WORKER_TOOLS_DIR: &str = "/opt/orbit/bin";

/// The catalog entry for `slug`.
pub fn catalog_worker_tool(slug: &str) -> Option<&'static CatalogWorkerTool> {
    WORKER_TOOL_CATALOG.iter().find(|tool| tool.slug == slug)
}

/// Which catalog tools an installation allows (`ORBIT_WORKER_TOOLS`, Helm
/// `launcher.tools.allowed`). A comma-separated list of slugs and risk classes; `all`
/// allows everything and `none` nothing. Unset or empty allows `utility` tools. The API
/// checks profiles against it and the launcher checks every launch again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerToolPolicy {
    entries: Vec<String>,
}

pub const WORKER_TOOLS_ENV: &str = "ORBIT_WORKER_TOOLS";

impl Default for WorkerToolPolicy {
    fn default() -> Self {
        Self::parse("")
    }
}

impl WorkerToolPolicy {
    pub fn from_env() -> Self {
        Self::parse(&std::env::var(WORKER_TOOLS_ENV).unwrap_or_default())
    }

    pub fn parse(value: &str) -> Self {
        let entries: Vec<String> = value
            .split(',')
            .map(|entry| entry.trim().to_ascii_lowercase())
            .filter(|entry| !entry.is_empty())
            .collect();
        if entries.is_empty() {
            Self {
                entries: vec![WorkerToolRisk::Utility.as_str().to_string()],
            }
        } else {
            Self { entries }
        }
    }

    pub fn allows(&self, tool: &CatalogWorkerTool) -> bool {
        self.entries
            .iter()
            .any(|entry| entry == "all" || entry == tool.slug || entry == tool.risk.as_str())
    }

    /// `Ok` when every slug is a catalog tool this installation allows, else one message
    /// per refused slug.
    pub fn check(&self, slugs: &[String]) -> Result<(), Vec<String>> {
        let mut problems = Vec::new();
        for (index, slug) in slugs.iter().enumerate() {
            if slugs[..index].contains(slug) {
                problems.push(format!("'{slug}' is listed twice"));
                continue;
            }
            match catalog_worker_tool(slug) {
                None => problems.push(format!("'{slug}' is not in the worker tool catalog")),
                Some(tool) if !self.allows(tool) => problems.push(format!(
                    "'{slug}' is an {} tool this installation does not allow (ORBIT_WORKER_TOOLS)",
                    tool.risk.as_str()
                )),
                Some(_) => {}
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rules the editor adds (ADR 0018, section 5): scoped to `bash`, they ask before
    /// commands that change resources and leave reads and other tools alone.
    #[test]
    fn suggested_approval_rules_ask_only_for_changing_shell_commands() {
        use orbit_domain::{
            evaluate_tool_call, validate_tool_policy, PolicyDecision, ToolCall, ToolPolicyAction,
            ToolPolicyMatcher, ToolPolicyRule,
        };
        let samples: &[(&str, &[&str], &[&str])] = &[
            (
                "kubectl",
                &[
                    "kubectl apply -f app.yaml",
                    "kubectl -n prod delete pod web-1",
                    "kubectl scale deploy/web --replicas=0",
                    "cd deploy && kubectl delete ns prod",
                    "KUBECONFIG=x kubectl apply -f a.yaml",
                    "sudo /usr/local/bin/kubectl -n prod exec web-1 -- sh",
                    "kubectl run debug --image=busybox",
                    "kubectl label node a gpu=true",
                    "kubectl annotate pod web-1 a=b",
                    "kubectl taint nodes a k=v:NoSchedule",
                    "kubectl set image deploy/web web=web:2",
                    "kubectl cp a web-1:/tmp/a",
                    "kubectl uncordon a",
                    "kubectl expose deploy web",
                    "kubectl autoscale deploy web --max=9",
                ],
                &[
                    "kubectl get pods -A",
                    "kubectl get pods -l run=web",
                    "cat docs/kubectl/apply.md",
                    "kubectl describe deploy web",
                    "kubectl logs web-1",
                ],
            ),
            (
                "helm",
                &[
                    "helm upgrade --install web ./chart",
                    "helm uninstall web",
                    "sudo helm uninstall web",
                ],
                &[
                    "helm list -A",
                    "helm template web ./chart",
                    "cat deploy/helm/install.md",
                ],
            ),
            (
                "tofu",
                &[
                    "tofu apply -auto-approve",
                    "tofu destroy",
                    "cd infra; tofu apply",
                ],
                &["tofu plan", "tofu validate"],
            ),
        ];
        let call = |tool: &str, arguments: serde_json::Value| ToolCall {
            tool: tool.into(),
            capability: None,
            effect: None,
            connection: None,
            arguments,
            cwd: None,
        };
        for (slug, changing, reading) in samples {
            let tool = catalog_worker_tool(slug).expect("catalog tool");
            let rule = ToolPolicyRule {
                id: uuid::Uuid::nil(),
                name: format!("Approve changes made with {}", tool.name),
                priority: 100,
                enabled: true,
                action: ToolPolicyAction::RequireApproval,
                matcher: ToolPolicyMatcher {
                    tool: Some("bash".into()),
                    command_regex: tool.suggested_approval_regex.map(str::to_string),
                    ..Default::default()
                },
                reason: None,
                impact: None,
            };
            assert!(validate_tool_policy(&rule).is_empty(), "{slug}");
            let decide = |call: &ToolCall| {
                evaluate_tool_call(
                    PolicyDecision::Allow,
                    PolicyDecision::Allow,
                    std::slice::from_ref(&rule),
                    call,
                )
                .decision
            };
            for command in *changing {
                assert_eq!(
                    decide(&call("Bash", serde_json::json!({ "command": command }))),
                    PolicyDecision::RequireApproval,
                    "{command}"
                );
            }
            for command in *reading {
                assert_eq!(
                    decide(&call("bash", serde_json::json!({ "command": command }))),
                    PolicyDecision::Allow,
                    "{command}"
                );
            }
            // Other tools carry no command; the `bash` scope keeps the rule off them.
            assert_eq!(
                decide(&call(
                    "read",
                    serde_json::json!({ "path": "chart/values.yaml" })
                )),
                PolicyDecision::Allow
            );
        }
    }

    #[test]
    fn catalog_tools_are_reported_and_match_versions_json() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../versions.json");
        let versions: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let pinned = versions["workerTools"].as_object().expect("workerTools");
        assert_eq!(pinned.len(), WORKER_TOOL_CATALOG.len());
        for tool in WORKER_TOOL_CATALOG {
            assert!(
                KNOWN_WORKER_TOOLS
                    .iter()
                    .any(|known| known.slug == tool.slug),
                "{} must be in KNOWN_WORKER_TOOLS so workers report it",
                tool.slug
            );
            assert_eq!(
                pinned[tool.slug]["version"].as_str(),
                Some(tool.version),
                "{} version",
                tool.slug
            );
            assert!(valid_slug(tool.slug));
            if let Some(regex) = tool.suggested_approval_regex {
                // Not anchored: `cd x && <tool> ...` counts too.
                assert!(regex.starts_with(&format!(r"\b{}\s", tool.slug)), "{regex}");
            }
        }
    }

    #[test]
    fn the_policy_allows_utility_tools_by_default() {
        let slugs = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let default = WorkerToolPolicy::parse("");
        assert!(default.check(&slugs(&["yq"])).is_ok());
        let refused = default
            .check(&slugs(&["kubectl", "wget", "yq", "yq"]))
            .unwrap_err();
        assert_eq!(refused.len(), 3, "{refused:?}");
        assert!(refused[0].contains("infrastructure"));

        let some = WorkerToolPolicy::parse("utility, KUBECTL");
        assert!(some.check(&slugs(&["kubectl", "yq"])).is_ok());
        assert!(some.check(&slugs(&["helm"])).is_err());
        assert!(WorkerToolPolicy::parse("all")
            .check(&slugs(&["helm", "tofu", "kubectl", "yq"]))
            .is_ok());
        assert!(WorkerToolPolicy::parse("none")
            .check(&slugs(&["yq"]))
            .is_err());
    }

    #[test]
    fn parses_versions_from_real_tool_output() {
        let cases = [
            ("git version 2.39.5", "2.39.5"),
            ("curl 7.88.1 (x86_64-pc-linux-gnu) libcurl/7.88.1", "7.88.1"),
            (
                "gh version 2.105.0 (2026-11-02)\nhttps://github.com/cli/cli",
                "2.105.0",
            ),
            ("glab 1.131.0 (abc1234)", "1.131.0"),
            ("ripgrep 13.0.0\n-SIMD -AVX (compiled)", "13.0.0"),
            ("jq-1.6", "1.6"),
            (
                "Client Version: v1.31.0\nKustomize Version: v5.4.2",
                "1.31.0",
            ),
            ("v3.16.2+g13654a5", "3.16.2"),
            ("OpenTofu v1.8.5\non linux_amd64", "1.8.5"),
            ("Python 3.11.2", "3.11.2"),
            ("v22.11.0", "22.11.0"),
            (
                "OpenBSD netcat (Debian patchlevel 1.219-1)\nusage: nc [-46CDdFhklNnrStUuvZz]",
                "1.219",
            ),
        ];
        for (output, expected) in cases {
            assert_eq!(
                parse_tool_version(output).as_deref(),
                Some(expected),
                "{output}"
            );
        }
        assert_eq!(parse_tool_version("x86_64 build 7"), None);
        assert_eq!(parse_tool_version(""), None);
    }

    #[test]
    fn known_tools_match_the_slugs_requirements_may_name() {
        let known: Vec<&str> = KNOWN_WORKER_TOOLS.iter().map(|tool| tool.slug).collect();
        assert_eq!(known, orbit_domain::WORKER_TOOL_SLUGS);
    }

    #[test]
    fn known_tools_have_unique_valid_slugs() {
        let mut seen = std::collections::HashSet::new();
        for tool in KNOWN_WORKER_TOOLS {
            assert!(valid_slug(tool.slug), "{}", tool.slug);
            assert!(seen.insert(tool.slug), "duplicate {}", tool.slug);
        }
    }

    #[test]
    fn sanitizing_keeps_well_formed_unique_reports() {
        let report = |slug: &str, version: Option<&str>| WorkerToolReport {
            slug: slug.into(),
            version: version.map(Into::into),
        };
        let kept = sanitize_tool_reports(&[
            report("jq", Some("1.6")),
            report("jq", Some("1.7")),
            report("Bad Slug", Some("1")),
            report("future-tool", Some("$(rm -rf /)")),
            report("", None),
        ]);
        assert_eq!(
            kept,
            vec![report("jq", Some("1.6")), report("future-tool", None)]
        );

        let many: Vec<_> = (0..100).map(|i| report(&format!("t{i}"), None)).collect();
        assert_eq!(sanitize_tool_reports(&many).len(), MAX_REPORTED_TOOLS);
    }
}
