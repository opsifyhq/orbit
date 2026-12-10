import assert from "node:assert/strict";
import { test } from "node:test";

import {
  isHarnessImage,
  joinTools,
  missingApprovalRules,
  missingTools,
  profileToolGaps,
  selectedInfrastructure,
  toggleRequirement,
  toggleTool,
  toolLocked,
  toolSummary,
  unmetRequirement,
  type CatalogTool,
} from "./worker-tools.ts";

test("tool summary lists each tool with its version when known", () => {
  assert.equal(
    toolSummary([{ slug: "git", version: "2.39.5" }, { slug: "nc" }, { slug: "jq", version: null }]),
    "git 2.39.5, nc, jq",
  );
  assert.equal(toolSummary([]), "");
});

const catalog = [
  { slug: "yq", risk: "utility", allowed: true },
  { slug: "kubectl", risk: "infrastructure", allowed: true },
  { slug: "helm", risk: "infrastructure", allowed: false },
].map((tool) => ({
  name: tool.slug,
  description: "",
  version: "1.0.0",
  license: "MIT",
  binaries: [tool.slug],
  ...tool,
})) as CatalogTool[];

test("toggling keeps catalog order and unknown slugs", () => {
  assert.deepEqual(toggleTool(catalog, ["kubectl"], "yq", true), ["yq", "kubectl"]);
  assert.deepEqual(toggleTool(catalog, ["yq", "kubectl"], "yq", false), ["kubectl"]);
  assert.deepEqual(toggleTool(catalog, ["gone", "kubectl"], "yq", true), ["yq", "kubectl", "gone"]);
});

test("a disallowed tool can be removed but not added", () => {
  const helm = catalog[2];
  assert.equal(toolLocked(helm, []), true);
  assert.equal(toolLocked(helm, ["helm"]), false);
  assert.equal(toolLocked(catalog[0], []), false);
});

test("infrastructure tools are picked out of the selection", () => {
  assert.deepEqual(
    selectedInfrastructure(catalog, ["yq", "helm"]).map((tool) => tool.slug),
    ["helm"],
  );
});

test("requirements toggle in the order workers report them", () => {
  assert.deepEqual(toggleRequirement(["helm"], "kubectl", true), ["kubectl", "helm"]);
  assert.deepEqual(toggleRequirement(["kubectl", "helm"], "kubectl", false), ["helm"]);
  assert.deepEqual(toggleRequirement(["wget"], "jq", true), ["jq", "wget"]);
});

test("a run is unmet only when no single live worker has every tool", () => {
  const kubectl = { live: true, tools: [{ slug: "kubectl" }, { slug: "jq" }] };
  const helm = { live: true, tools: [{ slug: "helm" }] };
  const both = { live: true, tools: [{ slug: "helm" }, { slug: "kubectl" }] };
  assert.equal(unmetRequirement([], []), null);
  assert.deepEqual(unmetRequirement(["kubectl", "helm"], [kubectl, helm]), { missing: ["helm"], liveWorkers: 2 });
  assert.equal(unmetRequirement(["kubectl", "helm"], [kubectl, both]), null);
  assert.deepEqual(unmetRequirement(["kubectl"], [{ ...both, live: false }]), { missing: ["kubectl"], liveWorkers: 0 });
  assert.deepEqual(missingTools(["tofu", "jq"], kubectl.tools), ["tofu"]);
  assert.equal(joinTools(["a", "b", "c"]), "a, b and c");
});

test("profile gaps name the tools skills and agents need that the profile lacks", () => {
  const skills = [
    { slug: "deploy", name: "Deploy", requiredTools: ["kubectl", "helm", "git"] },
    { slug: "plan", name: "Plan", requiredTools: ["tofu"] },
  ];
  const base = { harness: "opencode", image: "", tools: ["kubectl"], skills, skillSlugs: ["deploy"], agents: [] };
  assert.deepEqual(profileToolGaps(base), {
    gaps: [{ tool: "helm", neededBy: ["skill Deploy"] }],
    imageKnown: true,
  });
  assert.equal(profileToolGaps({ ...base, image: "ghcr.io/opsifyhq/orbit/orbit-worker-opencode" }).imageKnown, true);
  assert.equal(isHarnessImage("192.168.1.201:5000/orbit/orbit-worker-pi:0.37.0", "pi"), true);
  assert.equal(isHarnessImage("orbit-worker-claude:0.40.0", "claude_code"), true);
  assert.equal(isHarnessImage("registry/orbit-worker-opencode-k8s", "opencode"), false);
  const custom = profileToolGaps({
    ...base,
    image: "registry/custom",
    agents: [{ name: "Infra", skills: ["plan"], requiredTools: ["helm"] }],
  });
  assert.equal(custom.imageKnown, false);
  assert.deepEqual(custom.gaps, [
    { tool: "git", neededBy: ["skill Deploy"] },
    { tool: "helm", neededBy: ["skill Deploy", "agent Infra"] },
    { tool: "tofu", neededBy: ["Infra's skill Plan"] },
  ]);
});

test("suggested approval rules are scoped to bash and skipped when present", () => {
  const tool = (slug: string, risk: CatalogTool["risk"], regex: string | null): CatalogTool => ({
    slug,
    name: slug,
    description: "",
    version: "1",
    license: "",
    risk,
    binaries: [slug],
    suggestedApprovalRegex: regex,
    allowed: true,
  });
  const catalog = [tool("yq", "utility", null), tool("kubectl", "infrastructure", "^kubectl apply"), tool("helm", "infrastructure", "^helm upgrade")];
  const rules = missingApprovalRules(catalog, ["yq", "kubectl", "helm"], [
    { action: "require_approval", matcher: { tool: "Bash", commandRegex: "^helm upgrade" } },
    // An agent rule or one without the tool scope does not count.
    { agentId: "a", action: "require_approval", matcher: { tool: "bash", commandRegex: "^kubectl apply" } },
    { action: "require_approval", matcher: { commandRegex: "^kubectl apply" } },
  ]);
  assert.deepEqual(rules.map((rule) => rule.slug), ["kubectl"]);
  assert.deepEqual(rules[0].body.matcher, { tool: "bash", commandRegex: "^kubectl apply" });
  assert.equal(rules[0].body.action, "require_approval");
});
