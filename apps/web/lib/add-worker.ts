// What the Workers page needs to add a worker in one step: a name that is not taken,
// where the worker runs by default, which commands fit that place, and what each harness
// needs to sign in. The sign-in facts follow docs/guide/first-real-run.md.

/** The harnesses to offer until the list answers, and if it cannot be read. */
export const FALLBACK_HARNESSES = ["opencode", "pi", "claude_code", "mock"];

/** "OpenCode worker", or "OpenCode worker 2" when a setup already has that name. */
export function workerSetupName(harnessLabel: string, taken: readonly string[]): string {
  return freeSetupName(`${harnessLabel.trim() || "New"} worker`, taken);
}

/** `base`, or `base` with the next free number: the API refuses a name that is taken. */
export function freeSetupName(base: string, taken: readonly string[]): string {
  const used = new Set(taken.map((name) => name.trim().toLowerCase()));
  if (!used.has(base.toLowerCase())) return base;
  for (let n = 2; ; n += 1) {
    const candidate = `${base} ${n}`;
    if (!used.has(candidate.toLowerCase())) return candidate;
  }
}

/** The enabled setup that starts a worker for this harness and place, for every agent. */
export function setupFor<
  T extends { harnessKind: string; target: string; enabled: boolean; agentScope?: string | null; agentIds: readonly string[] },
>(profiles: readonly T[], harness: string, target: WorkerTarget): T | undefined {
  return profiles.find(
    (profile) =>
      profile.enabled && profile.harnessKind === harness && profile.target === target && profile.agentScope !== "selected",
  );
}

export type WorkerTarget = "local" | "docker" | "kubernetes";

function asTarget(value: string | null | undefined): WorkerTarget | undefined {
  return value === "local" || value === "docker" || value === "kubernetes" ? value : undefined;
}

/**
 * Where a new worker runs unless someone chooses otherwise: where the launcher starts
 * workers, when the installation says, because it cannot start one anywhere else. Without
 * that it is where this installation's workers run already. Online workers count first, then the enabled setups, then any
 * setup. With nothing to go on it is Docker, the API's own default.
 */
export function defaultWorkerTarget(
  liveWorkers: ReadonlyArray<{ live: boolean; target?: string | null }>,
  profiles: ReadonlyArray<{ target: string; enabled: boolean }>,
  launcherTarget?: string | null,
): WorkerTarget {
  const launches = asTarget(launcherTarget);
  if (launches) return launches;
  const groups = [
    liveWorkers.filter((worker) => worker.live).map((worker) => worker.target),
    profiles.filter((profile) => profile.enabled).map((profile) => profile.target),
    profiles.map((profile) => profile.target),
  ];
  for (const group of groups) {
    const counts = new Map<WorkerTarget, number>();
    for (const value of group) {
      const target = asTarget(value);
      if (target) counts.set(target, (counts.get(target) ?? 0) + 1);
    }
    const best = [...counts.entries()].sort((a, b) => b[1] - a[1])[0];
    if (best) return best[0];
  }
  return "docker";
}

export type BootstrapMode = "docker" | "compose" | "kubernetes";

export const BOOTSTRAP_MODE_LABEL: Record<BootstrapMode, string> = {
  docker: "Docker",
  compose: "Compose",
  kubernetes: "Kubernetes",
};

/**
 * The commands that fit a setup's target. A Kubernetes setup gets the manifest. Docker
 * and Local both mean a container on one machine, so they get the Docker command and
 * the Compose file.
 */
export function bootstrapModes(target: string | null | undefined): BootstrapMode[] {
  return target === "kubernetes" ? ["kubernetes"] : ["docker", "compose"];
}

export type HarnessLogin = {
  /** Needs no login at all. */
  none?: string;
  /** With a model provider ORBIT manages. */
  managed?: string;
  /** With the harness's own sign-in: what it is. */
  own?: string;
  /** Where the own sign-in goes, by target. */
  where?: (target: string) => string;
  /** The one-step flow can attach a variable set that holds the login. */
  variableSet?: boolean;
};

const SECRET_STEP =
  "An operator stores it as a Kubernetes Secret. Then choose Advanced setup and enter the Secret's name under Harness auth secret.";

function ownSignInPlace(quickStartVariable: string): (target: string) => string {
  return (target) =>
    target === "kubernetes"
      ? SECRET_STEP
      : `On the local quick start, set ${quickStartVariable} in .env to its path on your machine and run ./scripts/start-local.py again. For a worker you start by hand, choose Advanced setup and enter a Harness auth secret. The command then mounts the sign-in from the folder you run it in.`;
}

const HARNESS_LOGIN: Record<string, HarnessLogin> = {
  mock: { none: "The mock harness only simulates a run. It needs no login and no model." },
  opencode: {
    managed:
      "With a model provider that ORBIT manages, OpenCode needs nothing more. ORBIT hands it the address and the key for each run.",
    own: "With its own sign-in, OpenCode needs the file from opencode auth export, made on a machine where OpenCode is signed in.",
    where: ownSignInPlace("ORBIT_OPENCODE_AUTH_HOST_PATH"),
  },
  pi: {
    managed:
      "With a model provider that ORBIT manages, Pi needs nothing more. ORBIT hands it the address and the key for each run.",
    own: "With its own sign-in, Pi needs the Pi agent directory of a machine where Pi is signed in.",
    where: ownSignInPlace("ORBIT_PI_AGENT_HOST_DIR"),
  },
  claude_code: {
    own: "Claude Code cannot use a model provider that ORBIT manages. It needs a worker variable set that sets ANTHROPIC_API_KEY (an Anthropic API key) or CLAUDE_CODE_OAUTH_TOKEN (from claude setup-token) from a stored secret.",
    variableSet: true,
  },
};

/** What a harness needs to sign in, or undefined for a harness ORBIT has no facts about. */
export function harnessLogin(harness: string | null | undefined): HarnessLogin | undefined {
  return harness ? HARNESS_LOGIN[harness] : undefined;
}
