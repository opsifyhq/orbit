import { AUTONOMY_LEVELS } from "@orbit/contracts";
import { HARNESS_NAMES } from "./harness-names.ts";
import { describeSchedule } from "./schedule.ts";

// Human-friendly labels for the technical primitives ORBIT exposes in the UI.
// Kept in one place so capability ids, effects and cron expressions read like
// English everywhere instead of internal identifiers.

// Fallback names for when the connector catalogue is not at hand. They match the
// capability names in the built-in manifests (crates/orbit-api/src/connectors.rs);
// prefer the manifest's `name` where the catalogue is loaded.
const CAPABILITY_LABELS: Record<string, string> = {
  "notes.list": "List notes",
  "notes.create": "Create note",
  "messages.list": "List updates",
  "messages.send": "Send message",
  "mail.search": "Search mail",
  "mail.get": "Get mail",
  "mail.send": "Send mail",
  "mail.reply": "Reply to mail",
  "mail.forward": "Forward mail",
  "mail.mark_read": "Mark mail read",
  "mail.move": "Move mail",
  "issues.list": "List issues",
  "issues.get": "Get issue",
  "issues.comment": "Comment on issue",
  "issues.create": "Create issue",
  "issues.update": "Update issue",
  "pulls.list": "List pull requests",
  "pulls.get": "Get pull request",
  "pulls.create": "Create pull request",
  "checks.list": "List checks",
  "repo.checkout": "Checkout repository",
  "repo.commit": "Commit changes",
  "repo.push": "Push branch",
  "repo.deliver": "Commit, push and open request",
  "projects.list": "List projects",
  "group_issues.list": "List group issues",
  "boards.list": "List group boards",
  "merge_requests.list": "List merge requests",
  "merge_requests.get": "Get merge request",
  "merge_requests.create": "Create merge request",
  "merge_requests.comment": "Comment on merge request",
  "merge_requests.approve": "Approve merge request",
  "merge_requests.merge": "Merge merge request",
  "pipelines.status": "Pipeline status",
  "pods.logs": "Pod logs",
  "posts.search": "Search posts",
  "posts.create": "Publish a post",
  "request.send": "Send request",
};

const EFFECT_LABELS: Record<string, { label: string; tone: "safe" | "write" | "external" }> = {
  read: { label: "Read only", tone: "safe" },
  write: { label: "Can change data", tone: "write" },
  external_side_effect: { label: "Can publish or send", tone: "external" },
  none: { label: "No side effects", tone: "safe" },
};

export function capabilityLabel(capabilityId: string | null | undefined): string {
  if (!capabilityId) return "Action";
  const exact = CAPABILITY_LABELS[capabilityId];
  if (exact) return exact;

  // Generic fallback: "merge_requests.approve" -> "Approve merge requests".
  const [resource, action] = capabilityId.split(".");
  if (resource && action) {
    const resourceWords = resource.replace(/_/g, " ");
    const actionWord = action === "list" ? "List" : action.replace(/_/g, " ");
    return `${cap(actionWord)} ${resourceWords}`.replace(/\s+/g, " ").trim();
  }
  return capabilityId.replace(/[_-]+/g, " ");
}

export function effectLabel(effect: string | null | undefined): string {
  if (!effect) return "Unknown effect";
  return EFFECT_LABELS[effect]?.label ?? effect.replace(/_/g, " ");
}

export function effectTone(
  effect: string | null | undefined,
): "safe" | "write" | "external" {
  if (!effect) return "safe";
  return EFFECT_LABELS[effect]?.tone ?? "safe";
}

/**
 * What an agent may change, in the words the connection page uses. Below Prepare (level 3)
 * the platform refuses every write, whatever the agent's capabilities are.
 */
export function mayChange(effects: readonly string[], level: number | null | undefined): string[] {
  return (level ?? 0) >= 3 ? effects.map(effectLabel) : [];
}

/** The level's name as defined once in `@orbit/contracts` (Observe, Recommend, ...). */
export function autonomyName(level: number | null | undefined): string {
  if (level === null || level === undefined) return "Autonomy";
  return AUTONOMY_LEVELS.find((entry) => entry.level === level)?.name ?? `Level ${level}`;
}

const AUTONOMY_IN_SHORT: Record<number, string> = {
  1: "reads only",
  2: "proposes, changes nothing",
  3: "changes need approval",
  4: "may act within its limits",
};

/**
 * The level in a few plain words, for a list where "prepare" alone says nothing to a newcomer.
 * It says what the level allows, not what a run will do: the approval mode can still ask at level 4.
 */
export function autonomyInShort(level: number | null | undefined): string {
  return (level != null && AUTONOMY_IN_SHORT[level]) || autonomyName(level).toLowerCase();
}

const BRAND_NAMES: Record<string, string> = {
  github: "GitHub",
  gitlab: "GitLab",
  x: "X",
  kubernetes: "Kubernetes",
  telegram: "Telegram",
  webhook: "Webhook",
  // Harness names come from their one source.
  ...HARNESS_NAMES,
};

/** Product names keep their own capitalisation ("GitLab", not "Gitlab"). */
export function brandName(slug: string | null | undefined): string {
  if (!slug) return "";
  return (
    BRAND_NAMES[slug.toLowerCase()] ??
    slug.replace(/[_-]+/g, " ").replace(/\b\w/g, (char) => char.toUpperCase())
  );
}

const IDENTIFIER_WORDS: Record<string, string> = {
  api: "API",
  id: "ID",
  url: "URL",
  oidc: "OIDC",
  oauth2: "OAuth 2",
  oauth: "OAuth",
  hmac: "HMAC",
  sso: "SSO",
  jwks: "JWKS",
  ci: "CI",
};

/**
 * Turn a machine identifier into a label: "chatId" → "Chat ID", "api_token" →
 * "API token", "execution.cancel_requested" → "Execution cancel requested".
 */
export function humanizeIdentifier(value: string | null | undefined): string {
  if (!value) return "";
  const words = value
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/([A-Za-z])(\d)/g, "$1$2")
    .split(/[\s._-]+/)
    .filter(Boolean)
    .map((word) => word.toLowerCase());
  const merged: string[] = [];
  for (let index = 0; index < words.length; index += 1) {
    const pair = `${words[index]}${words[index + 1] ?? ""}`;
    if (IDENTIFIER_WORDS[pair] && words[index + 1]) {
      merged.push(IDENTIFIER_WORDS[pair]);
      index += 1;
    } else {
      merged.push(IDENTIFIER_WORDS[words[index]] ?? words[index]);
    }
  }
  const sentence = merged.join(" ");
  return sentence.charAt(0).toUpperCase() + sentence.slice(1);
}

export function toolLabel(toolOrCapability: string | null | undefined): string {
  if (!toolOrCapability) return "Tool action";
  const bare = toolOrCapability.replace(/^(github|gitlab)_/, "");
  const capability = bare.replace(/_/g, ".");
  return capabilityLabel(capability);
}

function cap(value: string): string {
  return value.charAt(0).toUpperCase() + value.slice(1);
}

/**
 * Describe a schedule in plain English ("Every weekday at 09:00 Amsterdam time").
 * Expressions without a simple reading are shown as cron.
 */
export function cronDescription(cron: string | null | undefined, timezone?: string | null): string {
  if (!cron) return "—";
  return describeSchedule(cron, timezone);
}

/**
 * A description as a person should read it. Skills imported from SKILL.md files often
 * carry raw YAML: a block-scalar marker (`>-`, `|`) and wrapping quotes. Those are
 * formatting, not content, so they are dropped and the whitespace is collapsed.
 */
export function cleanDescription(value: string | null | undefined): string {
  let text = (value ?? "").trim();
  text = text.replace(/^[>|][+-]?\s*/, "").trim();
  for (let i = 0; i < 2; i += 1) {
    const quoted = text.match(/^(["'])([\s\S]*)\1$/);
    if (!quoted) break;
    text = quoted[2].trim();
  }
  return text.replace(/\s+/g, " ");
}

/** Stands for a connection that is named somewhere but not in the viewer's list. */
export const UNSEEN_CONNECTION = "A connection you cannot see or that was deleted";
