import { HARNESS_NAMES } from "./harness-names.ts";
import { relativeTime } from "./utils.ts";
import { joinTools, unmetRequirement, type ToolReport } from "./worker-tools.ts";

/**
 * What a run needs before a worker can take it (#950 U2): a harness, a worker that is
 * online and offers it, and a model when ORBIT manages the model. The Overview, the agent
 * page, the Run dialog, Start work and "Run again" all read the same answers from here, so
 * they cannot disagree. The platform still decides; these only say it before submit.
 *
 * Kept free of React and of the `@/` alias so plain `node --test` tests can import it.
 */

export type WorkerLike = {
  live: boolean;
  harnesses: readonly string[];
  target: string;
  /** The worker setup the worker was started from. The API leaves it out for a setup the caller cannot see. */
  profileId?: string | null;
  /**
   * Which agents' runs the worker takes, as the API says for every worker: "all",
   * "selected" (its setup names the agents) or "none" (its setup is disabled).
   */
  agentScope?: string | null;
};

export type HarnessLike = {
  kind: string;
  name?: string;
  enabled?: boolean;
  implementationStatus?: string;
  descriptor?: {
    capabilities?: { supportsPlatformProviders?: boolean; harnessManagedProviders?: boolean };
  } | null;
};

type ModelLike = { management?: string; provider?: string | null; model?: string | null };

/** "Claude Code" for `claude_code`; an unknown kind is shown in words. */
export function harnessLabel(kind: string | null | undefined, harnesses?: readonly HarnessLike[]): string {
  if (!kind) return "";
  return (
    HARNESS_NAMES[kind] ??
    harnesses?.find((item) => item.kind === kind)?.name ??
    kind.replace(/[_-]+/g, " ").replace(/\b\w/g, (char) => char.toUpperCase())
  );
}

const article = (word: string) => (/^[aeiou]/i.test(word) ? "An" : "A");

/** "an OpenCode worker", "a Pi worker", for the middle of a sentence. */
export function aWorker(name: string): string {
  return `${article(name).toLowerCase()} ${name} worker`;
}

function listWords(items: string[]): string {
  if (items.length <= 1) return items[0] ?? "";
  return `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

/** A worker only takes runs placed on its own target, or placed anywhere. */
export function placementAllows(placement: string | null | undefined, target: string): boolean {
  return !placement || placement === "auto" || placement === target;
}

/**
 * The agent a run is for, and the worker setups this person can read. With an agent, a
 * worker is only counted when its setup takes that agent's runs. `setups` is undefined
 * while the list is loading or could not be read.
 */
export type AgentScope = {
  agentId?: string | null;
  setups: readonly WorkerSetupLike[] | undefined;
};

/**
 * Whether a worker takes runs of this agent, by the rule the API claims with (`claim` in
 * crates/orbit-api/src/handlers/worker_api.rs), which the workers list gives as one word
 * per worker: "all" takes every agent (also a worker without a setup), "none" takes
 * nothing (its setup is disabled), and "selected" takes only the agents its setup names.
 * `null` when it cannot be known: the word is missing, the setups are not loaded, or the
 * setup is not one this person can read.
 */
export function workerTakesAgent(
  worker: WorkerLike,
  agentId: string,
  setups: readonly WorkerSetupLike[] | undefined,
): boolean | null {
  if (worker.agentScope === "all") return true;
  if (worker.agentScope === "none") return false;
  if (worker.agentScope !== "selected" || !worker.profileId) return null;
  const setup = setups?.find((item) => item.id === worker.profileId);
  return setup ? setup.agentIds.includes(agentId) : null;
}

/**
 * How many online workers offer `harness` for this placement and, when `scope` names an
 * agent, take that agent's runs. `null` means it is not known: the worker list is still
 * loading or failed, or the only workers that could take the run have a setup whose
 * agents cannot be read. Never read `null` as "no worker", and never as "a worker".
 */
export function liveWorkerCount(
  workers: readonly WorkerLike[] | undefined,
  harness: string | null | undefined,
  placement?: string | null,
  scope?: AgentScope,
): number | null {
  if (!workers) return null;
  if (!harness) return 0;
  const offering = workers.filter(
    (worker) => worker.live && worker.harnesses.includes(harness) && placementAllows(placement, worker.target),
  );
  const agentId = scope?.agentId;
  if (!agentId) return offering.length;
  let takes = 0;
  let unknown = false;
  for (const worker of offering) {
    const answer = workerTakesAgent(worker, agentId, scope.setups);
    if (answer) takes += 1;
    else if (answer === null) unknown = true;
  }
  if (takes > 0) return takes;
  return unknown ? null : 0;
}

/**
 * Where a worker for a run placed on `placement` is started. A run placed anywhere gets one
 * where the launcher starts workers (`launcherTarget` in meta), or on this machine when the
 * installation does not say.
 */
export function workerTargetFor(
  placement: string | null | undefined,
  launcherTarget?: string | null,
): "local" | "docker" | "kubernetes" {
  for (const place of [placement, launcherTarget]) {
    if (place === "kubernetes" || place === "docker" || place === "local") return place;
  }
  return "local";
}

/** Whether the launcher can start a setup with this target. "This machine" is a Docker container too. */
function launcherStarts(target: string, launcherTarget: string | null | undefined): boolean {
  if (launcherTarget === "kubernetes") return target === "kubernetes";
  if (launcherTarget === "docker") return target !== "kubernetes";
  return true;
}

export type WorkerSetupLike = {
  id: string;
  harnessKind: string;
  enabled: boolean;
  target?: string | null;
  agentScope?: string | null;
  agentIds: readonly string[];
};

/**
 * The enabled worker setup a queued run can use: it offers the harness, covers the agent
 * and runs where the run is placed. A disabled or out-of-scope setup, or one on another
 * target than a pinned placement, would start a worker that never takes the run. For a run
 * placed anywhere, a setup the launcher cannot start is passed over.
 */
export function reusableWorkerSetup<T extends WorkerSetupLike>(
  profiles: readonly T[],
  run: { harness: string; agentId: string; placement?: string | null; launcherTarget?: string | null },
): T | undefined {
  const anywhere = !run.placement || run.placement === "auto";
  return profiles.find(
    (profile) =>
      profile.harnessKind === run.harness &&
      profile.enabled &&
      (profile.agentScope !== "selected" || profile.agentIds.includes(run.agentId)) &&
      // A setup without a recorded target is taken as it was before targets were checked.
      (!profile.target ||
        (anywhere ? launcherStarts(profile.target, run.launcherTarget) : profile.target === run.placement)),
  );
}

/**
 * The one step that gets a worker online for a harness, for someone who can manage workers.
 * Without a launcher ORBIT cannot start one: the setup's command does, and a setup that is
 * there already is used instead of making a second one. `launcher` is undefined while unknown.
 */
export function workerNextStep(input: {
  launcher: boolean | undefined;
  setups: readonly WorkerSetupLike[] | undefined;
  harness?: string | null;
  agentId?: string | null;
  placement?: string | null;
}): { label: string; href: string } {
  const { harness, setups, launcher } = input;
  if (launcher !== false) return { label: "Open Workers", href: "/workers" };
  const setup = setups?.find(
    (item) =>
      item.enabled &&
      (!harness || item.harnessKind === harness) &&
      (item.agentScope !== "selected" || !input.agentId || item.agentIds.includes(input.agentId)) &&
      (!item.target || placementAllows(input.placement, item.target)),
  );
  if (setup) return { label: "Start its worker", href: `/workers?command=${setup.id}` };
  return { label: "Add a worker", href: `/workers?add=1${harness ? `&harness=${harness}` : ""}` };
}

/** The harnesses that have an online worker now, in the order workers report them. */
export function onlineHarnesses(workers: readonly WorkerLike[] | undefined): string[] {
  const kinds: string[] = [];
  for (const worker of workers ?? []) {
    if (!worker.live) continue;
    for (const kind of worker.harnesses) if (!kinds.includes(kind)) kinds.push(kind);
  }
  return kinds;
}

/** The harness a run would use: the one chosen for it, then the agent's, then the default. */
export function effectiveHarness(options: {
  chosen?: string | null;
  agentHarness?: string | null;
  defaultHarness?: string | null;
}): string | null {
  return options.chosen || options.agentHarness || options.defaultHarness || null;
}

export type WorkerCheck =
  | { state: "unknown" }
  | { state: "no_harness" }
  | { state: "online"; harness: string; count: number }
  | { state: "offline"; harness: string };

/** Whether a worker can take a run on `harness` now. */
export function workerCheck(
  workers: readonly WorkerLike[] | undefined,
  harness: string | null | undefined,
  placement?: string | null,
  scope?: AgentScope,
): WorkerCheck {
  if (!harness) return { state: "no_harness" };
  const count = liveWorkerCount(workers, harness, placement, scope);
  if (count === null) return { state: "unknown" };
  return count > 0 ? { state: "online", harness, count } : { state: "offline", harness };
}

/**
 * "A Mock worker is online." Said for one agent, the count holds only workers whose setup
 * takes that agent's runs (`liveWorkerCount` with a scope). It still does not promise the
 * run is taken: the worker's tools and team visibility are checked when it claims.
 */
export function workerOnlineSentence(harness: string, count: number, harnesses?: readonly HarnessLike[]): string {
  const name = harnessLabel(harness, harnesses);
  return count === 1 ? `${article(name)} ${name} worker is online.` : `${count} ${name} workers are online.`;
}

/** "No Mock worker is online." */
export function noWorkerTitle(harness: string, harnesses?: readonly HarnessLike[]): string {
  return `No ${harnessLabel(harness, harnesses)} worker is online`;
}

/**
 * What happens to a run with no worker, and who can change that. Someone who can manage
 * workers reads what they can do; everyone else reads who to ask (`ask` is "an Owner").
 */
export function noWorkerSentence(options: {
  canManageWorkers: boolean;
  ask: string;
  /** The screen starts a worker itself after submit (Start work and the Run dialog do, for an Owner). */
  startsOne?: boolean;
  /** False when this installation has nothing that starts workers. */
  launcher?: boolean;
}): string {
  if (options.canManageWorkers && options.launcher === false) {
    return "The run waits in Queued until a worker for this harness connects. You start that worker with a command.";
  }
  if (options.canManageWorkers && options.startsOne) {
    return "ORBIT tries to start one when you run this. If it cannot, the run waits in Queued until a worker connects.";
  }
  return options.canManageWorkers
    ? "The run waits in Queued until a worker for this harness connects. Start one in Workers."
    : `The run waits in Queued until a worker for this harness connects. Ask ${options.ask} to add a worker.`;
}

/** The few words a harness choice carries: "Worker online", "No worker online", or nothing while unknown. */
export function harnessWorkerNote(
  workers: readonly WorkerLike[] | undefined,
  harness: string,
  placement?: string | null,
  scope?: AgentScope,
): string | null {
  const count = liveWorkerCount(workers, harness, placement, scope);
  if (count === null) return null;
  return count > 0 ? "Worker online" : "No worker online";
}

/**
 * The default harness to propose when none is set: one a worker is online for, real
 * harnesses before the simulating one. `null` when no worker is online for a harness that
 * can be chosen.
 */
export function proposedDefaultHarness(
  workers: readonly WorkerLike[] | undefined,
  harnesses: readonly HarnessLike[] | undefined,
): string | null {
  const online = onlineHarnesses(workers);
  const choosable = (harnesses ?? []).filter(
    (harness) => harness.enabled !== false && harness.implementationStatus === "available" && online.includes(harness.kind),
  );
  return (choosable.find((harness) => harness.kind !== "mock") ?? choosable[0])?.kind ?? null;
}

/**
 * The harness a run gets without asking, for an agent with none of its own and no default:
 * the only one that can run it now. `null` when there is a choice to make, or none.
 */
export function onlyOnlineHarness(
  workers: readonly WorkerLike[] | undefined,
  harnesses: readonly HarnessLike[] | undefined,
  placement?: string | null,
  scope?: AgentScope,
): string | null {
  const ready = (harnesses ?? []).filter(
    (harness) =>
      harness.enabled !== false &&
      harness.implementationStatus === "available" &&
      (liveWorkerCount(workers, harness.kind, placement, scope) ?? 0) > 0,
  );
  return ready.length === 1 ? ready[0].kind : null;
}

export type ProviderNeed =
  /** The harness simulates a run: no model is called. */
  | "none"
  /** The harness signs in with its own account on the worker and takes no ORBIT provider. */
  | "harness_only"
  /** The harness can use its own account, or an ORBIT provider. */
  | "optional"
  /** The harness has no account of its own: it needs an ORBIT provider. */
  | "required"
  | "unknown";

/** Whether a harness needs a model provider in ORBIT, read from its capabilities, never from its name. */
export function providerNeed(harness: string | null | undefined, harnesses: readonly HarnessLike[] | undefined): ProviderNeed {
  if (!harness) return "unknown";
  // The mock harness calls no model at all; that is what "mock" means, not a capability.
  if (harness === "mock") return "none";
  const capabilities = harnesses?.find((item) => item.kind === harness)?.descriptor?.capabilities;
  if (!capabilities) return "unknown";
  const own = capabilities.harnessManagedProviders === true;
  const platform = capabilities.supportsPlatformProviders !== false;
  if (own && !platform) return "harness_only";
  if (own) return "optional";
  return platform ? "required" : "unknown";
}

/**
 * The limit that refuses a run while another of the agent's runs is still active. The API
 * answers 429 `rate_limited` for this and for the hourly quota, so the message decides.
 */
export interface StartRefusal {
  active: number;
  maximum: number;
  /** The agent's runs that no online worker can take have reached their own limit. */
  waiting?: boolean;
}

export function concurrencyRefusal(error: unknown): StartRefusal | null {
  if (!error || typeof error !== "object") return null;
  const { status, message } = error as { status?: unknown; message?: unknown };
  if (status !== 429 || typeof message !== "string") return null;
  const waiting = message.match(/^(\d+) executions of this agent are already waiting/);
  if (waiting) return { active: Number(waiting[1]), maximum: Number(waiting[1]), waiting: true };
  const match = message.match(/already has (\d+) active execution\(s\); maxConcurrentExecutions is (\d+)/);
  return match ? { active: Number(match[1]), maximum: Number(match[2]) } : null;
}

/** The statuses that count against an agent's limit, as the executions list filter takes them. */
export const ACTIVE_EXECUTION_STATUSES = "queued,dispatched,running,awaiting_approval";

/**
 * The runs that are in the way: those a worker has come first, because a queued run may be
 * one that no worker can take, and that one does not count.
 */
export function runsInTheWay<T extends { status: string }>(runs: readonly T[], refusal: StartRefusal): T[] {
  const relevant = refusal.waiting ? runs.filter((run) => run.status === "queued") : [...runs];
  return relevant
    .sort((a, b) => Number(a.status === "queued") - Number(b.status === "queued"))
    .slice(0, Math.min(refusal.active, 5));
}

/** The refusal as a sentence a person can act on. */
export function concurrencyRefusalSentence(
  agentName: string,
  refusal: StartRefusal,
): string {
  if (refusal.waiting) {
    return `${refusal.active} runs of ${agentName} already wait, and no online worker can take them. Start a worker for them or cancel some, then try again.`;
  }
  const limit =
    refusal.maximum === 1
      ? `${agentName} runs one execution at a time`
      : `${agentName} runs at most ${refusal.maximum} executions at a time`;
  const inTheWay =
    refusal.active === 1 ? "one has not finished yet" : `${refusal.active} have not finished yet`;
  return `${limit}, and ${inTheWay}. Wait for it to finish or cancel it, then try again.`;
}

/** How the blocking run is described in its link: "Waiting for a worker", "Running". */
export function blockingRunState(status: string, waitingForApproval?: boolean): string {
  if (waitingForApproval) return "Waiting for approval";
  if (status === "queued") return "Queued, waiting for a worker";
  if (status === "awaiting_approval") return "Waiting for approval";
  if (status === "dispatched") return "Picked up by a worker";
  return "Running";
}

export type RunBlocker = {
  code: "no_harness" | "no_worker" | "model_missing" | "model_not_supported";
  title: string;
  /** Where it is fixed. */
  fix: "settings" | "workers" | "agent";
};

/**
 * Why an agent cannot run now on the harness it would use, most basic reason first. An
 * empty list with `ready: true` means a run started now would be picked up.
 */
export function agentRunBlockers(input: {
  agentHarness?: string | null;
  defaultHarness?: string | null;
  /** False while the default harness is not known: then a missing harness is not reported. */
  defaultKnown: boolean;
  workers: readonly WorkerLike[] | undefined;
  harnesses: readonly HarnessLike[] | undefined;
  model?: ModelLike;
  placement?: string | null;
  /** The agent and the worker setups, so a worker limited to other agents is not counted. */
  scope?: AgentScope;
  /** The agent runs on a schedule: nobody is there to choose, so only a stored harness counts. */
  scheduled?: boolean;
}): { harness: string | null; ready: boolean; blockers: RunBlocker[] } {
  const harness =
    effectiveHarness(input) ??
    (input.defaultKnown && !input.scheduled
      ? onlyOnlineHarness(input.workers, input.harnesses, input.placement, input.scope)
      : null);
  const blockers: RunBlocker[] = [];
  const name = harnessLabel(harness, input.harnesses);
  const workerCount = liveWorkerCount(input.workers, harness, input.placement, input.scope);
  if (!harness) {
    if (input.defaultKnown) {
      blockers.push({
        code: "no_harness",
        title: "No harness is chosen for this agent and no default harness is set. Each run has to pick one.",
        fix: "settings",
      });
    }
  } else if (workerCount === 0) {
    blockers.push({
      code: "no_worker",
      title: `No ${name} worker is online. A run would wait in Queued.`,
      fix: "workers",
    });
  }
  const model = input.model;
  if (model?.management === "platform" && harness !== "mock") {
    if (!model.provider?.trim() || !model.model?.trim()) {
      blockers.push({
        code: "model_missing",
        title: "ORBIT manages this agent's model, but no provider and model are set.",
        fix: "agent",
      });
    } else if (harness && providerNeed(harness, input.harnesses) === "harness_only") {
      blockers.push({
        code: "model_not_supported",
        title: `${name} cannot use a model that ORBIT manages. Let the harness manage the model, or run on another harness.`,
        fix: "agent",
      });
    }
  } else if (harness && model && model.management !== "platform" && providerNeed(harness, input.harnesses) === "required") {
    blockers.push({
      code: "model_missing",
      title: `${name} has no model account of its own. Choose an ORBIT provider and model for this agent.`,
      fix: "agent",
    });
  }
  // Not known also when the only workers have a setup whose agents cannot be read.
  const workersKnown = workerCount !== null;
  return { harness, ready: blockers.length === 0 && Boolean(harness) && workersKnown, blockers };
}

export type ReadinessLine = {
  id: "worker" | "provider" | "connection" | "agent" | "run";
  ok: boolean;
  /** Nothing has to be done here for a first run, and nothing is set up either. */
  optional?: boolean;
  /** Done or not needed, but the action is still offered: it is one of two ways. */
  offer?: boolean;
  /** What is true now, as one short sentence. */
  text: string;
};

/**
 * The one setup checklist (#966): worker, model, connection, agent, first run, in the order
 * a new installation needs them. The connection line is optional and never holds up `complete`. The default harness is part of the worker line. Lines whose facts
 * are not known (a list that did not load) are left out, never shown as missing.
 */
export function installationReadiness(input: {
  agentCount: number | undefined;
  /** Whether this person can see any run, of any age. */
  hasRun: boolean | undefined;
  /** Whether a run on a harness that calls a model succeeded. Undefined on an older API. */
  realRunDone?: boolean;
  /** Whether a run on the simulating harness succeeded. */
  simulatedRunDone?: boolean;
  /** The harnesses of the enabled worker setups. */
  setupHarnesses?: readonly string[];
  workers: readonly WorkerLike[] | undefined;
  harnesses: readonly HarnessLike[] | undefined;
  defaultHarness: string | null;
  defaultKnown: boolean;
  providerCount: number | undefined;
  /** Connections to a real service: the demo's mock connection is not counted. Undefined when not known. */
  connectionCount?: number;
}): { lines: ReadinessLine[]; complete: boolean } {
  const lines: ReadinessLine[] = [];
  const label = (kind: string) => harnessLabel(kind, input.harnesses);
  const online = onlineHarnesses(input.workers);
  const names = listWords(online.map(label));
  const fallback = input.defaultHarness;

  // A simulated run shows that ORBIT works, not what an agent does, so the steps lead to a
  // harness that calls a model. Someone who has had a real run may keep Mock as the default.
  const realOnline = online.filter((kind) => kind !== "mock");
  const wantsReal = input.realRunDone === false;
  const simulates = fallback === "mock" && wantsReal;
  const planned = (input.setupHarnesses ?? []).find((kind) => kind !== "mock");

  if (input.workers) {
    if (!online.length) {
      lines.push({
        id: "worker",
        ok: false,
        text: planned
          ? `${label(planned)} is set up, but its worker is not online. Nothing runs until one connects.`
          : "No worker is online. Nothing runs until one connects.",
      });
    } else if (wantsReal && !realOnline.length) {
      lines.push({
        id: "worker",
        ok: false,
        text: planned
          ? `Only simulated runs work now. ${label(planned)} is set up, but its worker is not online.`
          : "Only simulated runs work now. Real work needs a worker for a harness that calls a model.",
      });
    } else if (input.defaultKnown && (!fallback || (simulates && realOnline.length))) {
      lines.push({
        id: "worker",
        ok: false,
        text: fallback
          ? `A worker is online for ${names}, but the default harness is ${label(fallback)}, which only simulates runs.`
          : `A worker is online for ${names}, but no default harness is set, so every run has to pick one.`,
      });
    } else if (fallback && !online.includes(fallback)) {
      lines.push({
        id: "worker",
        ok: false,
        text: `A worker is online for ${names}, but the default harness is ${label(fallback)} and no worker is online for that.`,
      });
    } else if (fallback) {
      lines.push({ id: "worker", ok: true, text: `A worker is online for ${names}. The default harness is ${label(fallback)}.` });
    } else {
      lines.push({ id: "worker", ok: true, text: `A worker is online for ${names}.` });
    }
  }

  // The harness the first real run will use: the default, else one that is online or set up.
  const target = fallback && !simulates ? fallback : (realOnline[0] ?? planned ?? null);
  const need = providerNeed(target, input.harnesses);
  if (input.providerCount) {
    lines.push({ id: "provider", ok: true, text: "A model provider is set up." });
  } else if (target && need === "none") {
    lines.push({
      id: "provider",
      ok: true,
      optional: true,
      text: `Not needed: ${label(target)} simulates the work and calls no model.`,
    });
  } else if (target && need === "harness_only") {
    lines.push({
      id: "provider",
      ok: true,
      optional: true,
      text: `Not needed here: ${label(target)} uses its own account on the worker.`,
    });
  } else if (target && need === "optional") {
    lines.push({
      id: "provider",
      ok: true,
      optional: true,
      offer: true,
      text: `${label(target)} can use its own account on the worker, or a model provider you add here.`,
    });
  } else if (target && need === "required" && input.providerCount !== undefined) {
    lines.push({ id: "provider", ok: false, text: `${label(target)} needs a model provider, and none is set up.` });
  } else if (input.defaultKnown && !target && input.providerCount !== undefined) {
    lines.push({
      id: "provider",
      ok: true,
      optional: true,
      offer: true,
      text: "Depends on the harness: some use their own account on the worker, others need a model provider here.",
    });
  }

  // An agent reaches GitHub, GitLab or another service only through a connection, and guided
  // setup asks for one, so it comes before the agent. Many agents need none: never "missing".
  if (input.connectionCount !== undefined) {
    lines.push(
      input.connectionCount > 0
        ? { id: "connection", ok: true, text: input.connectionCount === 1 ? "A connection is set up." : `${input.connectionCount} connections are set up.` }
        : {
            id: "connection",
            ok: true,
            optional: true,
            offer: true,
            text: "Only needed when an agent works in GitHub, GitLab or another service.",
          },
    );
  }

  if (input.agentCount !== undefined) {
    lines.push(
      input.agentCount > 0
        ? { id: "agent", ok: true, text: input.agentCount === 1 ? "An agent exists." : `${input.agentCount} agents exist.` }
        : { id: "agent", ok: false, text: "No agent yet. An agent is what does the work." },
    );
  }

  if (input.hasRun !== undefined) {
    // An older API does not say how a run ended: then any run counts.
    const done = input.realRunDone ?? input.hasRun;
    lines.push(
      done
        ? { id: "run", ok: true, text: input.realRunDone ? "An agent has finished real work." : "An agent has been given work." }
        : {
            id: "run",
            ok: false,
            text: input.simulatedRunDone
              ? "A simulated run worked. A run that calls a model is still to come."
              : input.hasRun
                ? "Work was started, but no run has succeeded yet."
                : "No run yet. Give the agent a task and watch it work.",
          },
    );
  }

  // Complete is a claim about a worker with its harness, an agent and a run: all must be
  // known and met. A list that did not load leaves its line out, and that is not complete.
  const known = (id: ReadinessLine["id"]) => lines.some((line) => line.id === id);
  const complete =
    known("worker") && input.defaultKnown && known("agent") && known("run") && lines.every((line) => line.ok);
  return { lines, complete };
}

/**
 * The cancel dialog, worded for a run that is waiting or for one that has started. A run
 * a worker picked up (`dispatched`) has not started until it has a start time.
 */
export function cancelDialogWords(
  status: string,
  startedAt?: string | null,
): {
  title: string;
  description: string;
  confirmLabel: string;
  cancelLabel: string;
} {
  if (status === "queued") {
    return {
      title: "Cancel this waiting run?",
      description: "No worker has started it, so nothing has been done yet. It leaves the queue and does not run.",
      confirmLabel: "Cancel run",
      cancelLabel: "Leave it waiting",
    };
  }
  if (status === "dispatched" && !startedAt) {
    return {
      title: "Cancel this waiting run?",
      description: "A worker picked it up but has not started it, so nothing has been done yet. It does not run.",
      confirmLabel: "Cancel run",
      cancelLabel: "Leave it waiting",
    };
  }
  return {
    title: "Cancel this execution?",
    description: "The harness is told to stop. Work already done is not rolled back.",
    confirmLabel: "Cancel execution",
    cancelLabel: "Keep running",
  };
}

/** The question before starting a run again on a harness nobody is online for. */
export function rerunWithoutWorkerWords(
  harness: string,
  options: { canManageWorkers: boolean; ask: string },
  harnesses?: readonly HarnessLike[],
): { title: string; description: string; confirmLabel: string; cancelLabel: string } {
  return {
    title: `${noWorkerTitle(harness, harnesses)}. Run it anyway?`,
    description: noWorkerSentence(options),
    confirmLabel: "Run and wait",
    cancelLabel: "Do not run",
  };
}

type QueuedRun = {
  harnessKind: string;
  placement?: string | null;
  requiredTools?: string[] | null;
  agentId?: string | null;
};
type QueueWorker = WorkerLike & {
  tools?: ToolReport[] | null;
  lastHeartbeatAt: string;
  /** How many more runs it can take. Missing for a worker that does not report its limit. */
  freeSlots?: number | null;
};

/** The live workers that offer a queued run's harness where the run is placed. */
function offeringWorkers<T extends QueueWorker>(run: QueuedRun, workers: readonly T[]): T[] {
  return workers.filter(
    (worker) =>
      worker.live && worker.harnesses.includes(run.harnessKind) && placementAllows(run.placement, worker.target),
  );
}

/** Those of them that may take the run: without the ones known to leave its agent out. */
export function matchingWorkers<T extends QueueWorker>(
  run: QueuedRun,
  workers: readonly T[],
  setups?: readonly WorkerSetupLike[],
): T[] {
  return offeringWorkers(run, workers).filter(
    (worker) => !run.agentId || workerTakesAgent(worker, run.agentId, setups) !== false,
  );
}

/** The tools a queued run is waiting for, when no matching live worker has them all. */
export function missingToolsFor(
  run: QueuedRun,
  workers: readonly QueueWorker[],
  setups?: readonly WorkerSetupLike[],
): string[] | null {
  const matching = matchingWorkers(run, workers, setups);
  if (!matching.length) return null;
  return unmetRequirement(run.requiredTools ?? [], matching)?.missing ?? null;
}

/** What a queued run needs and what the online workers can do for it now. */
export function queuedHint(
  run: QueuedRun,
  workers: readonly QueueWorker[],
  loading: boolean,
  role: { canManageWorkers: boolean; roleKnown: boolean; ask: string },
  setups?: readonly WorkerSetupLike[],
): string {
  const required = run.requiredTools ?? [];
  const harness = harnessLabel(run.harnessKind);
  const need = `It needs ${aWorker(harness)}${
    run.placement && run.placement !== "auto" ? ` on ${run.placement}` : ""
  }${required.length ? ` with ${joinTools(required)}` : ""}.`;
  if (loading) return `${need} Checking which workers are online.`;
  const matching = matchingWorkers(run, workers, setups);
  const missing = missingToolsFor(run, workers, setups);
  if (missing) {
    const who =
      matching.length === 1
        ? `The online ${harness} worker lacks ${joinTools(missing)}.`
        : `None of the ${matching.length} online ${harness} workers has them all; the closest lacks ${joinTools(missing)}.`;
    const them = missing.length === 1 ? "it" : "them";
    const fix = role.canManageWorkers
      ? `Add ${them} to a worker setup under Extra command-line tools, or to the worker image.`
      : role.roleKnown
        ? `Ask ${role.ask} to add ${them} to a worker setup.`
        : "";
    return `${need} ${who} ${fix}`.trimEnd();
  }
  // With requirements, only workers that have every tool count as able to run it.
  const capable = matching.filter((worker) => !unmetRequirement(required, [worker]));
  if (capable.length > 0) {
    // Busy is only said when it is known: a worker without a free slot says 0.
    const open = capable.filter((worker) => worker.freeSlots !== 0);
    if (!open.length) {
      return `${need} ${capable.length} matching worker${capable.length === 1 ? " is" : "s are"} online and busy; it starts when a slot frees up.`;
    }
    const seen = relativeTime(open.map((worker) => worker.lastHeartbeatAt).sort((a, b) => Date.parse(b) - Date.parse(a))[0]);
    return open.length === 1
      ? `${need} 1 matching worker was last seen ${seen}.`
      : `${need} ${open.length} matching workers are online, the latest last seen ${seen}.`;
  }
  const liveWorkers = workers.filter((worker) => worker.live);
  if (liveWorkers.length === 0) {
    // The same words as before a run is started, without the part about Queued: it is queued.
    const fix = role.canManageWorkers ? "" : role.roleKnown ? `Ask ${role.ask} to add a worker.` : "";
    return `${need} No workers are online. ${fix}`.trimEnd();
  }
  const offering = offeringWorkers(run, workers).length;
  if (offering && !matching.length) {
    const who =
      offering === 1
        ? `The online ${harness} worker does not take runs of this agent.`
        : `None of the ${offering} online ${harness} workers takes runs of this agent.`;
    const its = offering === 1 ? "its worker setup" : "the worker setups";
    const fix = role.canManageWorkers
      ? `Check ${its}, or add another worker.`
      : role.roleKnown
        ? `Ask ${role.ask} to check ${its}.`
        : "";
    return `${need} ${who} ${fix}`.trimEnd();
  }
  const online = liveWorkers
    .map((worker) => `${worker.target}: ${worker.harnesses.map((kind) => harnessLabel(kind)).join(", ")}`)
    .join("; ");
  return liveWorkers.length === 1
    ? `${need} The one worker that is online cannot run it (${online}).`
    : `${need} None of the ${liveWorkers.length} online workers can run it (${online}).`;
}
