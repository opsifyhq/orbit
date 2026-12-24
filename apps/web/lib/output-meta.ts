import type { OutputDelivery, OutputInput, OutputView } from "./outputs";

/** Pure helpers for showing outputs; no runtime imports, so `node --test` can load it. */

export type OutputKind = OutputView["kind"];

/** How a run can end. A notification that names no events sends for these. */
export const FINISHED_EVENTS = ["succeeded", "failed", "cancelled"] as const;

/** Everything a notification can be sent for. */
export const OUTPUT_EVENTS = [...FINISHED_EVENTS, "approval_requested"] as const;

export const EVENT_LABEL: Record<(typeof OUTPUT_EVENTS)[number], string> = {
  succeeded: "Succeeded",
  failed: "Failed",
  cancelled: "Cancelled",
  approval_requested: "Waits for approval",
};

export const OUTPUT_KINDS: Array<{ kind: OutputKind; label: string; description: string }> = [
  { kind: "slack", label: "Slack", description: "Post to a channel through a Slack incoming webhook." },
  { kind: "mattermost", label: "Mattermost", description: "Post to a channel through a Mattermost incoming webhook." },
  { kind: "telegram", label: "Telegram", description: "Send a Bot API message to a chat or channel topic." },
  { kind: "webhook", label: "Webhook", description: "POST JSON with the event, the run and its text to any URL." },
  { kind: "s3", label: "S3 object storage", description: "Upload the rendered run result to Amazon S3 or RustFS." },
  { kind: "smtp", label: "Email (SMTP)", description: "Email the rendered run result through an SMTP server." },
];

export function kindLabel(kind: OutputKind): string {
  return OUTPUT_KINDS.find((item) => item.kind === kind)?.label ?? kind;
}

/** "succeeded, failed" → "Succeeded or failed"; read after "when a run". */
export function eventsLabel(events: string[]): string {
  const announces = events.includes("approval_requested");
  const finished: string[] = FINISHED_EVENTS.filter((event) => events.includes(event));
  if (!finished.length && !announces) return "Never: no events chosen";
  if (finished.length === FINISHED_EVENTS.length) {
    return announces ? "Every finished run, and when one waits for approval" : "Every finished run";
  }
  const ordered = announces ? [...finished, "waits for approval"] : finished;
  const text = ordered.length === 1 ? ordered[0] : `${ordered.slice(0, -1).join(", ")} or ${ordered[ordered.length - 1]}`;
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export type OutputState = "sending" | "failing" | "off" | "incomplete";

type Meta = {
  label: string;
  tone: "success" | "neutral" | "warning" | "danger" | "info";
  shape: "solid" | "slash" | "alert" | "cross" | "dashed" | "orbiting" | "paused";
};

/** A delivery that ended without the message arriving. */
export function deliveryFailed(delivery?: Pick<OutputDelivery, "status"> | null): boolean {
  return delivery?.status === "failed" || delivery?.status === "dead";
}

/**
 * Whether an output will send: missing what it needs, off, on but its last delivery
 * did not arrive, or on.
 */
export function outputState(
  output: Pick<OutputView, "enabled" | "hasWebhook" | "events" | "lastDelivery">,
): OutputState {
  if (!output.hasWebhook || output.events.length === 0) return "incomplete";
  if (!output.enabled) return "off";
  return deliveryFailed(output.lastDelivery) ? "failing" : "sending";
}

export const OUTPUT_STATUS: Record<OutputState, Meta> = {
  sending: { label: "On", tone: "success", shape: "solid" },
  failing: { label: "Failing", tone: "danger", shape: "cross" },
  off: { label: "Off", tone: "neutral", shape: "slash" },
  incomplete: { label: "Cannot send", tone: "warning", shape: "alert" },
};

/** Status of one delivery, in the words of the output page. */
export function deliveryStatus(delivery: Pick<OutputDelivery, "status" | "attempts">): Meta {
  switch (delivery.status) {
    case "succeeded":
      return { label: "Delivered", tone: "success", shape: "solid" };
    case "failed":
      return { label: "Refused", tone: "danger", shape: "cross" };
    case "dead":
      return { label: "Gave up", tone: "danger", shape: "alert" };
    case "sending":
      return { label: "Sending", tone: "info", shape: "orbiting" };
    case "skipped":
      return { label: "Skipped", tone: "neutral", shape: "slash" };
    case "pending":
      return delivery.attempts > 0
        ? { label: "Retrying", tone: "warning", shape: "paused" }
        : { label: "Queued", tone: "neutral", shape: "dashed" };
    default:
      return { label: delivery.status, tone: "neutral", shape: "dashed" };
  }
}

/** Why a delivery did not arrive, short enough for a list row: "HTTP 404" or the error. */
export function deliveryReason(delivery: Pick<OutputDelivery, "responseStatus" | "error" | "status">): string | null {
  if (delivery.status === "succeeded") return null;
  if (delivery.responseStatus) return `HTTP ${delivery.responseStatus}`;
  return delivery.error?.trim() || null;
}

const CREDENTIAL_NAMES: Partial<Record<OutputKind, string>> = {
  telegram: "bot token",
  smtp: "SMTP credential",
  s3: "S3 credential",
};

/** What the stored secret of this kind is called: "webhook URL", "bot token". */
export function credentialName(kind: OutputKind): string {
  return CREDENTIAL_NAMES[kind] ?? "webhook URL";
}

/** What is missing before an output can send and the section of its form that fixes it, or null. */
export function outputProblem(
  output: Pick<OutputView, "kind" | "hasWebhook" | "events">,
): { section: "destination" | "trigger"; text: string } | null {
  if (!output.hasWebhook) return { section: "destination", text: `No ${credentialName(output.kind)}` };
  if (output.events.length === 0) return { section: "trigger", text: "No events chosen" };
  return null;
}

type OutputScope = Pick<OutputView, "agentId" | "agentIds" | "teamId">;

/** The agents a notification names. With no agent and no team it sends for every agent. */
export function outputAgentIds(output: OutputScope): string[] {
  return output.agentIds?.length ? output.agentIds : output.agentId ? [output.agentId] : [];
}

/** Whether a finished run of this agent or agent team sends the notification. */
export function sendsFor(output: OutputScope, scope: "agent" | "team", id: string): boolean {
  if (scope === "team") return output.teamId === id;
  const agents = outputAgentIds(output);
  return !output.teamId && (agents.length === 0 || agents.includes(id));
}

/**
 * What a notification stops sending for when it is linked to an agent or team: it names agents
 * or one team, never both. Null when the new target joins the ones it has.
 */
export function linkReplaces(output: OutputScope, scope: "agent" | "team"): string | null {
  if (output.teamId) return scope === "team" ? "another agent team" : "an agent team";
  if (scope === "agent") return null;
  const agents = outputAgentIds(output).length;
  return agents ? `${agents} ${agents === 1 ? "agent" : "agents"}` : "every agent";
}

/** The body of an update that changes nothing but what is given. The webhook URL is left out, which keeps it. */
export function outputInput(output: OutputView, patch: Partial<OutputInput> = {}): OutputInput {
  return {
    name: output.name,
    kind: output.kind,
    agentId: output.agentId ?? null,
    teamId: output.teamId ?? null,
    events: output.events,
    config: output.config ?? {},
    ...(output.kind === "telegram"
      ? { chatId: output.chatId ?? "", messageThreadId: output.messageThreadId ?? null }
      : {}),
    template: output.template ?? null,
    enabled: output.enabled,
    ...patch,
  };
}

/**
 * Whether a credential made of two parts (SMTP username and password, S3 access key id
 * and secret, with an optional session token as `extra`) is incomplete. Without a stored
 * credential both parts are needed. With one, leaving every part empty keeps it, and any
 * typed part replaces it, so both are needed again.
 */
export function credentialPairMissing(first: string, second: string, stored: boolean, extra = ""): boolean {
  const typed = [first, second, extra].some((part) => part.trim() !== "");
  const complete = first.trim() !== "" && second.trim() !== "";
  return (!stored || typed) && !complete;
}

/** What is wrong with an S3 endpoint, by the rule of the API (`S3Config::endpoint_issue`). */
export function s3EndpointIssue(endpoint: string): string | null {
  const value = endpoint.trim();
  if (!value) return null;
  if (!/^https?:\/\/\S+$/i.test(value)) return "The S3 endpoint must start with https:// or http://.";
  return /^https?:\/\/[^/\\?#]+\/*$/i.test(value)
    ? null
    : "The S3 endpoint must be only the scheme, host and port, without a path.";
}

/**
 * Only an owner or admin may manage an output for every agent (`outputs.rs`). A custom
 * role counts as neither, as in the API.
 */
export function canSendToEveryAgent(role: string | null | undefined): boolean {
  return role === "owner" || role === "admin";
}
