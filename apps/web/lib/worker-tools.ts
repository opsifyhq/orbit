/**
 * What a worker reported about its command-line tools (ADR 0018, step 1). Pure helpers,
 * so `node --test` can load them.
 */

export type ToolReport = { slug: string; version?: string | null };

/** "git 2.39.5, jq 1.6, nc": each tool with its version when the worker found one. */
export function toolSummary(tools: readonly ToolReport[]): string {
  return tools.map((tool) => (tool.version ? `${tool.slug} ${tool.version}` : tool.slug)).join(", ");
}

/** A tool from `GET /api/v1/worker-tools` that a profile can add (ADR 0018, step 2). */
export type CatalogTool = {
  slug: string;
  name: string;
  description: string;
  version: string;
  license: string;
  risk: "utility" | "infrastructure";
  binaries: string[];
  suggestedApprovalRegex?: string | null;
  allowed: boolean;
};

/** The selection with `slug` turned on or off, in catalog order like the API stores it. */
export function toggleTool(
  catalog: readonly CatalogTool[],
  selected: readonly string[],
  slug: string,
  on: boolean,
): string[] {
  const next = new Set(selected);
  if (on) next.add(slug);
  else next.delete(slug);
  const known = catalog.map((tool) => tool.slug).filter((tool) => next.has(tool));
  // A slug the catalog no longer lists stays, so the API can say what is wrong with it.
  return [...known, ...selected.filter((tool) => next.has(tool) && !known.includes(tool))];
}

/**
 * A tool the installation does not allow cannot be added, but one already on the profile
 * can still be removed.
 */
export function toolLocked(tool: CatalogTool, selected: readonly string[]): boolean {
  return !tool.allowed && !selected.includes(tool.slug);
}

/** Selected infrastructure tools: these act with whatever credential the worker holds. */
export function selectedInfrastructure(catalog: readonly CatalogTool[], selected: readonly string[]): CatalogTool[] {
  return catalog.filter((tool) => tool.risk === "infrastructure" && selected.includes(tool.slug));
}

/**
 * Tools an agent or skill can require (ADR 0018, step 3): the slugs workers detect and
 * report. Must match `WORKER_TOOL_SLUGS` in crates/orbit-domain (a Rust test checks).
 */
export const REQUIRABLE_TOOLS = [
  { slug: "git", label: "git" },
  { slug: "curl", label: "curl" },
  { slug: "gh", label: "GitHub CLI (gh)" },
  { slug: "glab", label: "GitLab CLI (glab)" },
  { slug: "rg", label: "ripgrep (rg)" },
  { slug: "jq", label: "jq" },
  { slug: "yq", label: "yq" },
  { slug: "nc", label: "netcat (nc)" },
  { slug: "kubectl", label: "kubectl" },
  { slug: "helm", label: "Helm" },
  { slug: "tofu", label: "OpenTofu (tofu)" },
  { slug: "python3", label: "Python 3" },
  { slug: "node", label: "Node.js" },
  { slug: "cargo", label: "Cargo (Rust)" },
] as const;

/** The selection with `slug` turned on or off, in `REQUIRABLE_TOOLS` order. */
export function toggleRequirement(selected: readonly string[], slug: string, on: boolean): string[] {
  const next = new Set(selected);
  if (on) next.add(slug);
  else next.delete(slug);
  const known: string[] = REQUIRABLE_TOOLS.map((tool) => tool.slug).filter((tool) => next.has(tool));
  return [...known, ...selected.filter((tool) => next.has(tool) && !known.includes(tool))];
}

/** Required tools missing from what a worker reported, in the order they were required. */
export function missingTools(required: readonly string[], reported: readonly ToolReport[]): string[] {
  return required.filter((tool) => !reported.some((found) => found.slug === tool));
}

export type ToolCheckWorker = { live: boolean; tools?: readonly ToolReport[] | null };

/**
 * Why no live worker can claim a run that needs `required`, or null when one can (or
 * nothing is required). Checked per worker, like the claim: two workers that each have
 * half the tools cannot run it. `missing` is what the closest live worker lacks; with no
 * live worker it is every required tool.
 */
export function unmetRequirement(
  required: readonly string[],
  workers: readonly ToolCheckWorker[],
): { missing: string[]; liveWorkers: number } | null {
  if (!required.length) return null;
  const live = workers.filter((worker) => worker.live);
  let closest: string[] | null = null;
  for (const worker of live) {
    const missing = missingTools(required, worker.tools ?? []);
    if (!missing.length) return null;
    if (!closest || missing.length < closest.length) closest = missing;
  }
  return { missing: closest ?? [...required], liveWorkers: live.length };
}

/** "kubectl", "kubectl and helm", "kubectl, helm and tofu". */
export function joinTools(tools: readonly string[]): string {
  if (tools.length <= 1) return tools.join("");
  return `${tools.slice(0, -1).join(", ")} and ${tools[tools.length - 1]}`;
}

/** Tools the OpenCode, Pi and Claude Code images always have (ADR 0018, step 1). */
export const CORE_IMAGE_TOOLS = ["git", "curl", "gh", "glab", "rg", "jq", "nc"] as const;
const CORE_IMAGE_HARNESSES = ["opencode", "pi", "claude_code"];
const HARNESS_IMAGE: Record<string, string> = {
  opencode: "orbit-worker-opencode",
  pi: "orbit-worker-pi",
  claude_code: "orbit-worker-claude",
};

export type ToolGap = { tool: string; neededBy: string[] };

/**
 * Whether `image` is ORBIT's own image for the harness: empty (the installation default)
 * or the repository the API uses for `orbit-worker-<harness>` in any registry.
 */
export function isHarnessImage(image: string, harness: string): boolean {
  const name = image.trim().split("@")[0].split("/").pop()?.split(":")[0] ?? "";
  return name === "" || name === (HARNESS_IMAGE[harness] ?? `orbit-worker-${harness}`);
}

/**
 * Tools that skills on a worker profile, or the agents it is limited to, require but the
 * profile does not add. The installation's OpenCode and Pi images count as having the
 * core tools; for any other image nothing is assumed (`imageKnown` is false), since only
 * a running worker can say what its image contains.
 */
export function profileToolGaps(input: {
  harness: string;
  image: string;
  tools: readonly string[];
  skills: ReadonlyArray<{ slug: string; name: string; requiredTools?: readonly string[] | null }>;
  /** Slugs of the skills on the profile. */
  skillSlugs: readonly string[];
  /** The agents the profile is limited to; empty when it serves every agent. */
  agents: ReadonlyArray<{ name: string; skills: readonly string[]; requiredTools?: readonly string[] | null }>;
}): { gaps: ToolGap[]; imageKnown: boolean } {
  const imageKnown = CORE_IMAGE_HARNESSES.includes(input.harness) && isHarnessImage(input.image, input.harness);
  const has = new Set<string>([...input.tools, ...(imageKnown ? CORE_IMAGE_TOOLS : [])]);
  const needs = new Map<string, string[]>();
  const need = (tools: readonly string[] | null | undefined, who: string) => {
    for (const tool of tools ?? []) {
      if (has.has(tool)) continue;
      const list = needs.get(tool) ?? [];
      if (!list.includes(who)) list.push(who);
      needs.set(tool, list);
    }
  };
  const skill = (slug: string) => input.skills.find((item) => item.slug === slug);
  for (const slug of input.skillSlugs) {
    const found = skill(slug);
    if (found) need(found.requiredTools, `skill ${found.name}`);
  }
  for (const agent of input.agents) {
    need(agent.requiredTools, `agent ${agent.name}`);
    for (const slug of agent.skills) {
      const found = skill(slug);
      if (found) need(found.requiredTools, `${agent.name}'s skill ${found.name}`);
    }
  }
  const order: string[] = REQUIRABLE_TOOLS.map((tool) => tool.slug);
  const gaps = [...needs.entries()]
    .map(([tool, neededBy]) => ({ tool, neededBy }))
    .sort((a, b) => order.indexOf(a.tool) - order.indexOf(b.tool));
  return { gaps, imageKnown };
}

/** The native tool that runs shell commands, as tool policy rules name it (case-insensitive). */
export const SHELL_POLICY_TOOL = "bash";

export type PolicyLike = {
  agentId?: string | null;
  enabled?: boolean;
  action: string;
  matcher: { tool?: string | null; commandRegex?: string | null };
};

export type SuggestedRule = {
  slug: string;
  name: string;
  body: {
    name: string;
    action: "require_approval";
    matcher: { tool: string; commandRegex: string };
    reason: string;
    impact: string;
  };
};

/**
 * Org-wide approval rules for the infrastructure tools in `selected` that suggest one and
 * do not have it yet (ADR 0018, section 5). Each rule is scoped to the shell tool: a
 * `commandRegex` rule without `tool` would also stop every call that has no command.
 */
export function missingApprovalRules(
  catalog: readonly CatalogTool[],
  selected: readonly string[],
  policies: readonly PolicyLike[],
): SuggestedRule[] {
  const present = (regex: string) =>
    policies.some(
      (policy) =>
        !policy.agentId &&
        policy.enabled !== false &&
        policy.action === "require_approval" &&
        policy.matcher.commandRegex === regex &&
        (policy.matcher.tool ?? "").toLowerCase() === SHELL_POLICY_TOOL,
    );
  return selectedInfrastructure(catalog, selected)
    .filter((tool) => tool.suggestedApprovalRegex && !present(tool.suggestedApprovalRegex))
    .map((tool) => ({
      slug: tool.slug,
      name: tool.name,
      body: {
        name: `Approve changes made with ${tool.name}`,
        action: "require_approval" as const,
        matcher: { tool: SHELL_POLICY_TOOL, commandRegex: tool.suggestedApprovalRegex! },
        reason: `${tool.name} can change clusters or cloud resources outside connector approvals.`,
        impact: `Runs a ${tool.name} command that can create, change or delete resources.`,
      },
    }));
}
