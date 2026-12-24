import { brandName, capabilityLabel, humanizeIdentifier } from "./presentation.ts";
import type { ExecutionEventRecord } from "./types.ts";

/**
 * Turns raw harness/worker events into the story of a run: what the agent said,
 * what it did, what the platform allowed, and what a person decided.
 *
 * Written against real OpenCode and mock-harness event streams. Unknown shapes fall
 * back to the server's own message, so nothing is ever hidden by a failed guess.
 */

export type EventTone = "plain" | "muted" | "agent" | "action" | "warning" | "danger" | "success";

export interface EventView {
  /** Short label for who or what this line is about. */
  label: string;
  tone: EventTone;
  title: string;
  /** One line of supporting detail (a path, a command, arguments). */
  detail?: string;
  /** A decision the platform or a person made about this action. */
  badge?: { text: string; tone: "neutral" | "success" | "warning" | "danger" };
  /** Agent prose: rendered as text rather than in the mono log face. */
  prose?: boolean;
  /** The connection a failed call used, to name it and lead to it. */
  connectionId?: string;
}

function data(event: ExecutionEventRecord): Record<string, unknown> {
  return event.data && typeof event.data === "object" ? (event.data as Record<string, unknown>) : {};
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}

function oneLine(value: unknown, max = 140): string {
  const line = String(value ?? "")
    .replace(/\s+/g, " ")
    .trim();
  if (line.length <= max) return line;
  // Cut between words where there is one near the end, and say that something was cut.
  const cut = line.slice(0, max - 1);
  const space = cut.lastIndexOf(" ");
  return `${(space > max * 0.6 ? cut.slice(0, space) : cut).trimEnd()}…`;
}

/** "opsifyhq/orbit", "#58" and friends, pulled from connector arguments. */
function target(args: Record<string, unknown>): string {
  const repo = [args.owner, args.repo ?? args.project].filter(Boolean).join("/");
  const number = args.number ?? args.iid ?? args.issue_number;
  return [number !== undefined ? `#${number}` : "", repo ? `in ${repo}` : ""].filter(Boolean).join(" ");
}

function argumentSummary(args: Record<string, unknown>): string | undefined {
  const entries = Object.entries(args)
    .filter(([key]) => !["owner", "repo", "project", "number", "iid"].includes(key))
    .slice(0, 3)
    .map(([key, value]) => `${key}: ${oneLine(value, 90)}`);
  return entries.length ? entries.join(", ") : undefined;
}

const TOOL_VERBS: Record<string, string> = {
  write: "Wrote",
  edit: "Edited",
  patch: "Edited",
  read: "Read",
  shell: "Ran",
  bash: "Ran",
  grep: "Searched for",
  glob: "Looked for files matching",
  list: "Listed",
  webfetch: "Fetched",
  websearch: "Searched the web for",
  todowrite: "Updated its task list",
  task: "Started a sub-task",
};

/** What a harness-internal tool call did, in a few words. */
function describeTool(tool: string, input: Record<string, unknown>): { title: string; detail?: string } {
  const name = tool.toLowerCase();

  if (name === "question") {
    const first = record((Array.isArray(input.questions) ? input.questions : [])[0]);
    const text = oneLine(first.question ?? first.header ?? "", 200);
    return {
      title: text ? `Asked: ${text}` : "Asked a question",
      detail: "Nobody can answer inside a run. The agent has to carry on by itself.",
    };
  }

  if (name === "execute") {
    // Code Mode: the agent writes a small script against its tools.
    const code = String(input.code ?? "");
    const calls = [...code.matchAll(/tools\.\w+\.(\w+)\s*\(/g)].map((match) => match[1]);
    if (calls.length) {
      return { title: `Called ${[...new Set(calls)].map((call) => call.replace(/_/g, " ")).join(", ")}` };
    }
    if (/\bsearch\s*\(/.test(code)) return { title: "Looked up which tools it has" };
    return { title: "Ran a script", detail: oneLine(code, 160) || undefined };
  }

  const subject = input.path ?? input.filePath ?? input.command ?? input.pattern ?? input.query ?? input.url;
  const verb = TOOL_VERBS[name];
  if (verb) {
    return { title: subject ? `${verb} ${oneLine(subject)}` : verb };
  }
  return {
    title: humanizeIdentifier(tool) || "Used a tool",
    detail: subject ? oneLine(subject) : undefined,
  };
}

interface StatusView {
  title: string;
  tone?: EventTone;
  detail?: string;
}

/** Friendlier wording for the worker's bookkeeping lines. */
function describeStatus(message: string, data: Record<string, unknown> = {}): StatusView {
  let match = message.match(/^execution queued(?: as rerun of \S+)?; waiting for an? (\S+) worker(?: \(placement: (\w+)\))?/);
  if (match) {
    const where = match[2] && match[2] !== "auto" ? ` on ${match[2]}` : "";
    return { title: `Queued, waiting for ${article(brandName(match[1]))} worker${where}`, tone: "muted" };
  }
  if (/^execution dispatched to harness/.test(message)) return { title: "Picked up by a worker", tone: "muted" };
  match = message.match(/^harness session (\S+) started/);
  if (match) return { title: "Harness session started", tone: "muted" };
  match = message.match(/^policy-enforcing tool broker ready \((\d+) (.+?) tools?\)/);
  if (match) {
    // Older workers persisted "GitHub tools" even when they served another connector.
    const subject = match[2] === "GitHub" ? "connector" : match[2];
    const names = Array.isArray(data.toolNames)
      ? data.toolNames.filter((name): name is string => typeof name === "string")
      : [];
    return {
      title: `${match[1]} ${subject} tools made available to the agent`,
      detail: names.length ? oneLine(names.join(", "), 300) : undefined,
      tone: "muted",
    };
  }
  if (/^repository checkout skipped/.test(message)) {
    return { title: "No repository to check out; the agent starts in an empty workspace", tone: "muted" };
  }
  match = message.match(/^execution (?:finished with status )?(succeeded|cancelled)/);
  if (match) return { title: match[1] === "succeeded" ? "Finished successfully" : "Cancelled", tone: match[1] === "succeeded" ? "success" : "muted" };
  if (/^a worker took this execution but never started it/.test(message)) {
    return { title: "Ended: the worker that took it never started it", tone: "danger" };
  }
  if (/^cancelled; the worker that took this execution never started it/.test(message)) {
    return { title: "Cancelled before the worker started it", tone: "muted" };
  }
  if (/^worker heartbeat expired/.test(message)) {
    return { title: "Ended: the worker stopped responding", tone: "danger" };
  }
  if (/^worker restarted; execution outcome is unknown/.test(message)) {
    return { title: "Ended: the worker restarted mid-run", tone: "danger" };
  }
  if (/^worker stopped reporting this execution/.test(message)) {
    return { title: "Ended: the worker stopped reporting this run", tone: "danger" };
  }
  if (/^worker container was OOMKilled/.test(message)) {
    return { title: "Ended: the worker was OOMKilled", tone: "danger" };
  }
  if (/^worker (pod|container) was evicted/.test(message)) {
    return { title: "Ended: the worker pod was evicted", tone: "danger" };
  }
  if (/^worker container exited/.test(message)) {
    return { title: "Ended: the worker container exited", tone: "danger" };
  }
  if (/^worker pod was lost/.test(message)) {
    return { title: "Ended: the worker was lost", tone: "danger" };
  }
  match = message.match(/^execution finished with status (\w+)/);
  if (match) return { title: `Ended: ${humanizeIdentifier(match[1]).toLowerCase()}`, tone: "danger" };
  return { title: message };
}

function article(word: string) {
  return `${/^[aeiou]/i.test(word) ? "an" : "a"} ${word}`;
}

export function describeEvent(event: ExecutionEventRecord): EventView {
  const d = data(event);
  const capability = typeof d.capability === "string" ? d.capability : null;
  const tool = typeof d.tool === "string" ? d.tool : null;
  const args = record(d.arguments ?? d.input);
  const failed = event.level === "error" || event.kind === "error";

  // What the agent said along the way, or its final answer.
  if (event.kind === "output") {
    return { label: "Agent", tone: "agent", title: event.message, prose: true };
  }

  if (event.kind === "log" && d.source === "memory") {
    const memoryEvent = typeof d.event === "string" ? d.event : "event";
    const count = typeof d.count === "number" ? d.count : null;
    const bytes = typeof d.bytes === "number" ? d.bytes : null;
    const previews = Array.isArray(d.entries)
      ? d.entries
          .map((entry) => {
            const item = record(entry);
            const kind = typeof item.kind === "string" ? item.kind : "memory";
            const preview = typeof item.preview === "string" ? item.preview : "";
            return preview ? `${kind}: ${preview}` : kind;
          })
          .join(" · ")
      : typeof d.preview === "string"
        ? d.preview
        : "";
    const error = typeof d.error === "string" ? d.error : "";
    const detail =
      previews ||
      error ||
      [count !== null ? `${count} ${count === 1 ? "entry" : "entries"}` : null, bytes !== null ? `${bytes} bytes` : null]
        .filter(Boolean)
        .join(" · ");
    return {
      label: "Memory",
      tone: memoryEvent.endsWith("_failed") ? "warning" : "plain",
      title: event.message,
      detail: detail ? oneLine(detail, 300) : undefined,
      badge: {
        text: memoryEvent === "retrieved" ? "Retrieved" : memoryEvent === "stored" ? "Stored" : "Warning",
        tone: memoryEvent === "retrieved" ? "neutral" : memoryEvent === "stored" ? "success" : "warning",
      },
    };
  }

  if (event.kind === "log" && d.source === "auto_mode") {
    const outcome = typeof d.outcome === "string" ? d.outcome : "ask";
    const decisionSource = typeof d.decisionSource === "string" ? d.decisionSource : "unknown";
    const reason = typeof d.reason === "string" ? d.reason : event.message;
    const model = typeof d.model === "string" && d.model ? d.model : null;
    const risk = typeof d.risk === "string" && d.risk ? d.risk : null;
    const tokens = typeof d.tokens === "number" && d.tokens > 0 ? `${d.tokens} tokens` : null;
    const latency = typeof d.latencyMs === "number" && d.latencyMs > 0 ? `${d.latencyMs} ms` : null;
    const sourceLabel =
      decisionSource === "model" ? "decision model" : decisionSource === "budget" ? "budget limit" : "fallback";
    const details = [reason, model ? `model ${model}` : null, risk ? `risk ${risk}` : null, tokens, latency, sourceLabel]
      .filter(Boolean)
      .join(" · ");
    return {
      label: "Auto mode",
      tone: outcome === "allow" ? "success" : outcome === "deny" ? "danger" : "warning",
      title: event.message,
      detail: oneLine(details, 300),
      badge: {
        text: outcome === "allow" ? "Allowed" : outcome === "deny" ? "Denied" : "Review",
        tone: outcome === "allow" ? "success" : outcome === "deny" ? "danger" : "warning",
      },
    };
  }

  if (event.kind === "tool_call") {
    // Approval lifecycle, reported by the platform about a connector action.
    const approval = event.message.match(/^approval (requested|approved|rejected|expired) for (\S+)/);
    if (approval) {
      const action = `${capabilityLabel(approval[2])} ${target(args)}`.trim();
      const state = approval[1];
      if (state === "requested") {
        return {
          label: "Approval",
          tone: "warning",
          title: `Asked a person to approve: ${action}`,
          detail: argumentSummary(args),
          badge: { text: "Waiting", tone: "warning" },
        };
      }
      return {
        label: "Approval",
        tone: state === "approved" ? "success" : "danger",
        title:
          state === "approved"
            ? `A person approved: ${capabilityLabel(approval[2])}`
            : state === "rejected"
              ? `A person rejected: ${capabilityLabel(approval[2])}`
              : `Nobody decided in time: ${capabilityLabel(approval[2])}`,
        badge: {
          text: humanizeIdentifier(state),
          tone: state === "approved" ? "success" : "danger",
        },
      };
    }

    // A connector capability, executed (or refused) by the platform.
    if (capability) {
      const action = `${capabilityLabel(capability)} ${target(args)}`.trim();
      if (failed) {
        const reason = String(d.error ?? event.message);
        const connectionId = typeof d.connectionId === "string" ? d.connectionId : undefined;
        if (d.callOutcome === "unknown") {
          return {
            label: "Action",
            tone: "warning",
            title: `Not confirmed: ${action}`,
            detail:
              "No usable answer came back, so it may have been applied. Check the target before you run this again.",
            badge: { text: "Unknown", tone: "warning" },
            connectionId,
          };
        }
        const refused = /requires approval/.test(reason);
        return {
          label: "Action",
          tone: "danger",
          title: `Not done: ${action}`,
          detail: refused
            ? /expired/.test(reason)
              ? "It needed approval and nobody decided in time."
              : "It needed approval and was rejected."
            : oneLine(reason, 200),
          badge: { text: refused ? "Blocked" : "Failed", tone: "danger" },
          connectionId: refused ? undefined : connectionId,
        };
      }
      const decision = typeof d.decision === "string" ? d.decision : null;
      if (decision === "deny") {
        return {
          label: "Action",
          tone: "danger",
          title: `Refused: ${action}`,
          detail: typeof d.reason === "string" ? `${d.reason.charAt(0).toUpperCase()}${d.reason.slice(1)}.` : undefined,
          badge: { text: "Blocked", tone: "danger" },
        };
      }
      return {
        label: "Action",
        tone: "action",
        title: action,
        detail: argumentSummary(args),
        badge:
          decision === "allow"
            ? { text: d.effect === "read" ? "Allowed (read only)" : "Allowed", tone: "success" }
            : decision === "require_approval"
              ? { text: "Approved", tone: "success" }
            : decision
              ? { text: humanizeIdentifier(decision), tone: "neutral" }
              : undefined,
      };
    }

    // Something the agent did inside its own workspace.
    if (tool) {
      const described = describeTool(tool, record(d.input));
      const isQuestion = tool.toLowerCase() === "question";
      return {
        label: isQuestion ? "Question" : "Tool",
        tone: isQuestion ? "warning" : failed ? "danger" : "plain",
        title: described.title,
        detail: described.detail ?? (failed && !isQuestion ? oneLine(d.output ?? d.error ?? "", 200) || undefined : undefined),
        badge: failed && !isQuestion ? { text: "Failed", tone: "danger" } : undefined,
      };
    }

    return { label: "Tool", tone: failed ? "danger" : "plain", title: event.message };
  }

  if (event.kind === "status") {
    const status = describeStatus(event.message, d);
    return { label: "Run", tone: status.tone ?? "plain", title: status.title, detail: status.detail };
  }

  if (event.kind === "error") {
    const status = describeStatus(event.message, d);
    if (status.title !== event.message) {
      return { label: "Run", tone: "danger", title: status.title, detail: status.detail };
    }
    const code = typeof d.code === "string" ? d.code : null;
    const codeTitle =
      code === "worker_oom"
        ? "Ended: the worker was OOMKilled"
        : code === "worker_evicted"
          ? "Ended: the worker pod was evicted"
          : code === "worker_exited"
            ? "Ended: the worker container exited"
            : code === "worker_lost"
              ? "Ended: the worker was lost"
              : null;
    return { label: "Run", tone: "danger", title: codeTitle ?? event.message };
  }

  return {
    label: event.kind === "log" ? "Log" : humanizeIdentifier(event.kind) || "Event",
    tone: failed ? "danger" : event.level === "warn" ? "warning" : "muted",
    title: event.message,
  };
}

/**
 * The default view: the run's story. Everything a person would retell is in:
 * what the agent said and did, what was allowed or refused, how it ended.
 * Left for "Everything": debug logs, metrics and bookkeeping about tool discovery.
 */
export function isKeyEvent(event: ExecutionEventRecord): boolean {
  if (event.kind === "status" || event.kind === "error" || event.kind === "output") return true;
  if (event.kind === "tool_call") {
    const d = data(event);
    if (d.capability || /^approval /.test(event.message)) return true;
    const tool = typeof d.tool === "string" ? d.tool.toLowerCase() : "";
    if (!tool) return event.level !== "debug";
    if (tool === "todowrite") return false;
    if (tool === "execute") {
      // A script that only wraps connector calls duplicates the Action lines.
      const code = String(record(d.input).code ?? "");
      return !/tools\.\w+\.\w+\s*\(/.test(code) && !/\bsearch\s*\(/.test(code);
    }
    return true;
  }
  if (event.kind === "log") {
    const source = data(event).source;
    return source === "auto_mode" || source === "memory" || event.level === "warn" || event.level === "error";
  }
  return false;
}

/** The last thing the agent said, for runs that end without a result. */
export function lastAgentMessage(events: ExecutionEventRecord[]): string | null {
  for (let index = events.length - 1; index >= 0; index -= 1) {
    if (events[index].kind === "output" && events[index].message.trim()) return events[index].message;
  }
  return null;
}

/** Provider and model the run was dispatched with, when the worker recorded them. */
export function dispatchedModel(events: ExecutionEventRecord[]): string | null {
  for (const event of events) {
    if (event.kind !== "status" || !/^execution dispatched/.test(event.message)) continue;
    const d = data(event);
    const parts = [d.provider, d.model].filter((part): part is string => typeof part === "string" && part.length > 0);
    return parts.length ? parts.join(" / ") : null;
  }
  return null;
}

/** What a run did through its connections, read from its events in order. */
export interface RunActions {
  /** Writes that went through, each named with its target. */
  applied: string[];
  /** Writes that got no usable answer: they may have been applied. */
  unknown: string[];
  /** Refused, rejected or failed, and not done by a later try (the rule of `actionNotDone`). */
  notDone: number;
  /** A write failed under an older worker, which did not say whether it was applied. */
  unsaid: boolean;
}

export function runActions(events: readonly ExecutionEventRecord[]): RunActions {
  const actions: RunActions = { applied: [], unknown: [], notDone: 0, unsaid: false };
  const calls = events.filter((event) => event.kind === "tool_call").map((event) => ({ event, d: data(event) }));
  const worked = new Map(
    calls.filter(({ d }) => d.callHash && !d.callOutcome).map(({ event, d }) => [d.callHash, event.seq]),
  );
  for (const { event, d } of calls) {
    const args = record(d.arguments);
    const name = () => `${capabilityLabel(String(d.capability))} ${target(args) || argumentSummary(args) || ""}`.trim();
    if (/^approval /.test(event.message)) {
      if (/^approval (rejected|expired) for /.test(event.message)) actions.notDone += 1;
    } else if (d.decision === "deny") {
      actions.notDone += 1;
    } else if (d.callOutcome === "unknown") {
      actions.unknown.push(name());
    } else if (d.callOutcome === "not_applied") {
      if (!d.approvalRefused && !((worked.get(d.callHash) ?? 0) > event.seq)) actions.notDone += 1;
    } else if (typeof d.capability !== "string" || d.effect === "read") {
      continue;
    } else if (event.level === "error") {
      if (!/requires approval/.test(String(d.error))) actions.unsaid = true;
    } else {
      actions.applied.push(name());
    }
  }
  return actions;
}

/** The line above a run's timeline. Null while there is nothing to say for certain. */
export function actionCounts({ applied, unknown, notDone, unsaid }: RunActions, ended: boolean): string | null {
  if (ended && !applied.length && !unknown.length && !unsaid) {
    const refused = notDone === 1 ? " 1 action was not done." : notDone ? ` ${notDone} actions were not done.` : "";
    return `No outside change was made through ORBIT.${refused}`;
  }
  const counts = [
    applied.length ? `${applied.length} applied` : null,
    notDone ? `${notDone} not done` : null,
    unknown.length ? `${unknown.length} not confirmed` : null,
  ].filter(Boolean);
  return counts.length ? `Actions through ORBIT: ${counts.join(", ")}.` : null;
}

/**
 * The question before a run that changed something, or may have, is started again.
 * `historyRead` is false when the events are not all there: they cannot say "nothing" then.
 */
export function runAgainWords(
  { applied, unknown }: RunActions,
  historyRead = true,
): { title: string; description: string; confirmLabel: string; cancelLabel: string } | null {
  if (historyRead && !applied.length && !unknown.length) return null;
  const named = (names: string[]) => (names.length > 1 ? `${names[0]}, and ${names.length - 1} more` : names[0]);
  return {
    title: "Run this again?",
    description: [
      historyRead
        ? null
        : "ORBIT could not read all of this run's history, so it cannot say what the run changed.",
      unknown.length
        ? `Not confirmed: ${named(unknown)}. It may have been applied, so check the target first.`
        : null,
      applied.length ? `This run already did: ${named(applied)}.` : null,
      "A new run can do it a second time.",
    ]
      .filter(Boolean)
      .join(" "),
    confirmLabel: "Run again",
    cancelLabel: "Do not run",
  };
}
