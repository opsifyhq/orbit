/**
 * Pure validation for the worker profile form. Most rules mirror the API's
 * (`orbit_domain::worker_resources`, `auth_secret`, the env mapping checks, "Selected
 * agents" with none picked), so the form flags what the server would reject before the
 * user saves. A few are the form's own and stricter than the API: a tag in the image field
 * and the Kubernetes + Docker driver pairing.
 * No runtime imports, so `node --test` can load it.
 */

export type ProfileField =
  | "name"
  | "harness"
  | "target"
  | "driver"
  | "image"
  | "tag"
  | "authSecret"
  | "cpuRequest"
  | "cpuLimit"
  | "memoryRequest"
  | "memoryLimit"
  | "workspaceSize"
  | "replicas"
  | "envMappings"
  | "nativeTools"
  | "agents";

export type ProfileSection = "runtime" | "scope" | "permissions" | "environment" | "resources";

export const FIELD_SECTION: Record<ProfileField, ProfileSection> = {
  name: "runtime",
  harness: "runtime",
  target: "runtime",
  driver: "runtime",
  image: "runtime",
  tag: "runtime",
  authSecret: "runtime",
  cpuRequest: "resources",
  cpuLimit: "resources",
  memoryRequest: "resources",
  memoryLimit: "resources",
  workspaceSize: "resources",
  replicas: "resources",
  envMappings: "environment",
  nativeTools: "permissions",
  agents: "scope",
};

// ---------------------------------------------------------------------------------------
// Quantities

/** A Kubernetes CPU quantity in millicores: `250m`, `1`, `0.5`. Same rule as the API. */
export function parseCpuMillis(value: string): number | null {
  const text = value.trim();
  if (!text) return null;
  if (text.endsWith("m")) {
    const millis = text.slice(0, -1);
    if (!/^\d+$/.test(millis)) return null;
    const parsed = Number(millis);
    return parsed > 0 ? parsed : null;
  }
  if (!/^\d+(\.\d+)?$|^\.\d+$/.test(text)) return null;
  const cores = Number(text);
  if (!Number.isFinite(cores) || cores <= 0) return null;
  return Math.round(cores * 1000);
}

const MEMORY_UNITS: Array<[string, number]> = [
  ["Ki", 1024],
  ["Mi", 1024 ** 2],
  ["Gi", 1024 ** 3],
  ["Ti", 1024 ** 4],
  ["K", 1000],
  ["M", 1000 ** 2],
  ["G", 1000 ** 3],
  ["T", 1000 ** 4],
];

/** A memory quantity in bytes: whole numbers only (`512Mi`, `2Gi`), as the API parses it. */
export function parseMemoryBytes(value: string): number | null {
  const text = value.trim();
  if (!text) return null;
  for (const [suffix, multiplier] of MEMORY_UNITS) {
    if (text.endsWith(suffix)) {
      const number = text.slice(0, -suffix.length);
      return /^\d+$/.test(number) ? Number(number) * multiplier : null;
    }
  }
  return /^\d+$/.test(text) ? Number(text) : null;
}

export type QuantityKind = "cpu" | "memory";

/** The units the form offers. A stored value in another unit is kept and offered too. */
export const QUANTITY_UNITS: Record<QuantityKind, string[]> = {
  cpu: ["m", ""],
  memory: ["Mi", "Gi"],
};

/** `"250m"` → `{ amount: "250", unit: "m" }`; `"1"` → `{ amount: "1", unit: "" }`. */
export function splitQuantity(value: string, kind: QuantityKind): { amount: string; unit: string } {
  const text = value.trim();
  if (kind === "cpu") {
    return text.endsWith("m") ? { amount: text.slice(0, -1), unit: "m" } : { amount: text, unit: "" };
  }
  const match = /^(.*?)(Ki|Mi|Gi|Ti|K|M|G|T)?$/.exec(text);
  return { amount: match?.[1] ?? text, unit: match?.[2] ?? "" };
}

export function joinQuantity(amount: string, unit: string): string {
  const trimmed = amount.trim();
  return trimmed ? `${trimmed}${unit}` : "";
}

const UNIT_FACTOR: Record<QuantityKind, Record<string, number>> = {
  cpu: { m: 1, "": 1000 },
  memory: { Ki: 1024, Mi: 1024 ** 2, Gi: 1024 ** 3, Ti: 1024 ** 4, K: 1000, M: 1000 ** 2, G: 1000 ** 3, T: 1000 ** 4, "": 1 },
};

/**
 * The amount re-expressed in another unit, so switching MiB to GiB keeps the size.
 * Memory stays whole: an amount that does not divide evenly is kept as typed.
 */
export function convertAmount(amount: string, from: string, to: string, kind: QuantityKind): string {
  const number = Number(amount.trim());
  const fromFactor = UNIT_FACTOR[kind][from];
  const toFactor = UNIT_FACTOR[kind][to];
  if (!amount.trim() || !Number.isFinite(number) || !fromFactor || !toFactor) return amount;
  const converted = (number * fromFactor) / toFactor;
  if (kind === "memory" && !Number.isInteger(converted)) return amount;
  if (kind === "cpu" && to === "m" && !Number.isInteger(converted)) return amount;
  return String(Number(converted.toFixed(3)));
}

export type ResourceValues = {
  cpuRequest: string;
  cpuLimit: string;
  memoryRequest: string;
  memoryLimit: string;
  workspaceSize: string;
};

export type FieldIssue = { field: ProfileField; message: string };

/** Empty means "use the installation default", which the API accepts. */
export function resourceIssues(values: ResourceValues): FieldIssue[] {
  const issues: FieldIssue[] = [];
  for (const field of ["cpuRequest", "cpuLimit"] as const) {
    if (values[field].trim() && parseCpuMillis(values[field]) === null) {
      issues.push({ field, message: "Enter a CPU amount above zero, like 250 millicores or 1 core." });
    }
  }
  for (const field of ["memoryRequest", "memoryLimit", "workspaceSize"] as const) {
    if (values[field].trim() && parseMemoryBytes(values[field]) === null) {
      issues.push({ field, message: "Enter a whole number of MiB or GiB, like 512 MiB or 2 GiB." });
    }
  }
  const cpuRequest = parseCpuMillis(values.cpuRequest);
  const cpuLimit = parseCpuMillis(values.cpuLimit);
  if (cpuRequest !== null && cpuLimit !== null && cpuRequest > cpuLimit) {
    issues.push({ field: "cpuRequest", message: "The CPU request cannot be higher than the limit." });
  }
  const memoryRequest = parseMemoryBytes(values.memoryRequest);
  const memoryLimit = parseMemoryBytes(values.memoryLimit);
  if (memoryRequest !== null && memoryLimit !== null && memoryRequest > memoryLimit) {
    issues.push({ field: "memoryRequest", message: "The memory request cannot be higher than the limit." });
  }
  return issues;
}

/** Starting sizes for the Resources section. Custom values stay possible. */
export const RESOURCE_PRESETS: Array<{ id: string; label: string; values: ResourceValues }> = [
  {
    id: "small",
    label: "Small",
    values: { cpuRequest: "100m", cpuLimit: "1", memoryRequest: "256Mi", memoryLimit: "1Gi", workspaceSize: "1Gi" },
  },
  {
    id: "medium",
    label: "Medium",
    values: { cpuRequest: "500m", cpuLimit: "2", memoryRequest: "1Gi", memoryLimit: "4Gi", workspaceSize: "5Gi" },
  },
  {
    id: "large",
    label: "Large",
    values: { cpuRequest: "1", cpuLimit: "4", memoryRequest: "4Gi", memoryLimit: "8Gi", workspaceSize: "20Gi" },
  },
];

/** The preset these values match exactly, if any. */
export function matchingPreset(values: ResourceValues): string | null {
  const same = (a: string, b: string, parse: (v: string) => number | null) => parse(a) === parse(b);
  const preset = RESOURCE_PRESETS.find(
    ({ values: p }) =>
      same(p.cpuRequest, values.cpuRequest, parseCpuMillis) &&
      same(p.cpuLimit, values.cpuLimit, parseCpuMillis) &&
      same(p.memoryRequest, values.memoryRequest, parseMemoryBytes) &&
      same(p.memoryLimit, values.memoryLimit, parseMemoryBytes) &&
      same(p.workspaceSize, values.workspaceSize, parseMemoryBytes),
  );
  return preset?.id ?? null;
}

// ---------------------------------------------------------------------------------------
// Names and references

/** A name a shell and a process environment will both accept. */
export const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

export type InlineMappingLike = {
  envVar: string;
  source: "connection" | "secret";
  connectionId: string;
  secretKey: string;
  secretRef?: string | null;
};

/** Per-row problems, indexed like the rows, plus whether any row has one. */
export function envMappingIssues(rows: InlineMappingLike[]): {
  rows: Array<{ envVar?: string; source?: string }>;
  count: number;
} {
  const names = rows.map((row) => row.envVar.trim());
  let count = 0;
  const result = rows.map((row, index) => {
    const issue: { envVar?: string; source?: string } = {};
    const name = names[index];
    if (!name) issue.envVar = "Name the variable.";
    else if (!ENV_NAME.test(name)) issue.envVar = "Letters, digits and underscores only, not starting with a digit.";
    else if (names.indexOf(name) !== index) issue.envVar = "This name is already used above.";
    if (row.source === "connection" ? !row.connectionId : !row.secretKey.trim() && !row.secretRef) {
      issue.source = row.source === "connection" ? "Choose a connection." : "Enter the stored secret's key.";
    }
    if (issue.envVar || issue.source) count += 1;
    return issue;
  });
  return { rows: result, count };
}

/** Harness auth Secrets are Kubernetes object names: a DNS label (the API's rule). */
export function authSecretIssue(name: string): string | null {
  const text = name.trim();
  if (!text) return null;
  if (text.length > 63) return "At most 63 characters.";
  if (!/^[a-z0-9]([-a-z0-9]*[a-z0-9])?$/.test(text)) {
    return "Lowercase letters, digits and hyphens, starting and ending with a letter or digit.";
  }
  return null;
}

const IMAGE_COMPONENT = "[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*";
const IMAGE_REPOSITORY = new RegExp(
  `^(?:[A-Za-z0-9.-]+(?::[0-9]+)?/)?${IMAGE_COMPONENT}(?:/${IMAGE_COMPONENT})*$`,
);

/** The image repository, without a tag or digest (the tag is its own field). */
export function imageIssue(image: string): string | null {
  const text = image.trim();
  if (!text) return null;
  if (/\s/.test(text)) return "No spaces.";
  if (/^[a-z]+:\/\//i.test(text)) return "Leave out the scheme, for example registry.example.com/team/worker.";
  const lastSegment = text.slice(text.lastIndexOf("/") + 1);
  if (text.includes("@") || lastSegment.includes(":")) {
    return "Leave out the tag or digest; set the version under Image version.";
  }
  if (!IMAGE_REPOSITORY.test(text)) return "This is not a valid image name. Use lowercase, for example ghcr.io/acme/worker.";
  return null;
}

/**
 * A tag, optionally pinned to its content with `@sha256:<64 hex digits>`, as a
 * disconnected site does with the digests from its bundle (#706).
 */
export function tagIssue(tag: string): string | null {
  const text = tag.trim();
  if (!text) return null;
  const [name, digest, ...rest] = text.split("@");
  if (!/^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$/.test(name)) {
    return "Letters, digits, dots, dashes and underscores, at most 128 characters.";
  }
  if (rest.length || (digest !== undefined && !/^sha256:[a-f0-9]{64}$/.test(digest))) {
    return "A digest after the tag is written @sha256: and 64 lowercase hex digits.";
  }
  return null;
}

// ---------------------------------------------------------------------------------------
// Agent scope

/** "Selected agents" with none picked would claim nothing; the API refuses it at `agentIds`. */
export function agentScopeIssue(scope: string, agentIds: readonly string[]): string | null {
  return scope === "selected" && agentIds.length === 0
    ? "Select at least one agent, or let the worker claim all agents."
    : null;
}

// ---------------------------------------------------------------------------------------
// Target and driver

/**
 * The per-execution Docker driver needs a Docker socket inside the worker. Worker pods on
 * Kubernetes never get one (the admission policy forbids hostPath), so the pairing cannot work.
 */
export function driverIssue(target: string, driver: string): string | null {
  if (target === "kubernetes" && driver === "docker") {
    return "Kubernetes workers have no Docker socket. Use a long-lived process.";
  }
  return null;
}

// ---------------------------------------------------------------------------------------
// Native OpenCode tool permissions

export type ToolDecision = "allow" | "ask" | "deny";
/** `custom` marks a row the user names; built-in tools are rows of the fixed list. */
export type ToolRule = { tool: string; decision: ToolDecision; custom?: boolean };

/**
 * OpenCode's native tool names, as the OpenCode adapter treats them. `webfetch` and
 * `websearch` are not here: the adapter sets them from the profile's web tool switches,
 * overriding any rule.
 */
export const KNOWN_OPENCODE_TOOLS: Array<{ tool: string; description: string }> = [
  { tool: "read", description: "Read files in the workspace" },
  { tool: "glob", description: "Find files by pattern" },
  { tool: "grep", description: "Search file contents" },
  { tool: "list", description: "List directories" },
  { tool: "edit", description: "Change files" },
  { tool: "write", description: "Create or overwrite files" },
  { tool: "patch", description: "Apply a patch" },
  { tool: "bash", description: "Run shell commands" },
];

/** Tools the web switches control; a rule for them would be ignored. */
export const WEB_SWITCH_TOOLS = ["webfetch", "websearch"];

const DECISIONS = new Set<string>(["allow", "ask", "deny"]);

/** The stored map as rows; entries with an unknown decision are dropped (the API refuses them). */
export function toolRulesFrom(value: unknown): ToolRule[] {
  if (!value || typeof value !== "object" || Array.isArray(value)) return [];
  return Object.entries(value as Record<string, unknown>)
    .filter((entry): entry is [string, ToolDecision] => typeof entry[1] === "string" && DECISIONS.has(entry[1]))
    .map(([tool, decision]) =>
      KNOWN_OPENCODE_TOOLS.some((known) => known.tool === tool) ? { tool, decision } : { tool, decision, custom: true },
    );
}

export function toolRulesBody(rules: ToolRule[]): Record<string, ToolDecision> {
  return Object.fromEntries(
    rules.filter((rule) => rule.tool.trim()).map((rule) => [rule.tool.trim(), rule.decision]),
  );
}

/** Problems with the custom (not built-in) rows, indexed like `rules`. */
export function toolRuleIssues(rules: ToolRule[]): Array<string | undefined> {
  const names = rules.map((rule) => rule.tool.trim());
  return rules.map((rule, index) => {
    const name = names[index];
    if (!name) return "Name the tool.";
    if (/\s/.test(name)) return "Tool names have no spaces.";
    if (rule.custom && KNOWN_OPENCODE_TOOLS.some((known) => known.tool === name)) {
      return `${name} has its own row above.`;
    }
    if (WEB_SWITCH_TOOLS.includes(name)) {
      return `Use the web ${name === "webfetch" ? "fetch" : "search"} switch above; a rule for ${name} is ignored.`;
    }
    // A duplicate is reported on the row the user named, never on a built-in row.
    const clashes = (i: number) => i !== index && names[i] === name;
    if (rule.custom) {
      if (rules.some((other, i) => clashes(i) && (!other.custom || i < index))) return "This tool already has a rule.";
    } else if (rules.some((other, i) => clashes(i) && !other.custom && i < index)) {
      return "This tool already has a rule.";
    }
    return undefined;
  });
}

// ---------------------------------------------------------------------------------------
// Server validation issues

const RESOURCE_PATHS: Array<[string, ProfileField]> = [
  ["resources.requests.cpu", "cpuRequest"],
  ["resources.limits.cpu", "cpuLimit"],
  ["resources.requests.memory", "memoryRequest"],
  ["resources.limits.memory", "memoryLimit"],
  ["resources.workspace", "workspaceSize"],
];

const PATH_FIELDS: Record<string, ProfileField> = {
  name: "name",
  harnessKind: "harness",
  target: "target",
  executionDriver: "driver",
  image: "image",
  imageTag: "tag",
  authSecretName: "authSecret",
  envMappings: "envMappings",
  envMappingIds: "envMappings",
  env: "envMappings",
  nativeToolPermissions: "nativeTools",
  agentIds: "agents",
  agentScope: "agents",
  replicas: "replicas",
};

/**
 * Where a server validation issue belongs. Resource issues arrive under `resources` with
 * the exact field named in the message, so the message picks the field.
 */
export function fieldForServerIssue(issue: { path: string; message: string }): ProfileField | null {
  const path = issue.path.trim();
  const head = path.split(/[.[]/)[0];
  if (head === "resources") {
    const named = RESOURCE_PATHS.find(([prefix]) => path.startsWith(prefix) || issue.message.startsWith(prefix));
    return named ? named[1] : "cpuLimit";
  }
  return PATH_FIELDS[head] ?? null;
}
