// What the Workers page says about launches: which failures are news, what a launcher
// error means in plain words, and how a pinned image tag relates to the platform.

import { compareVersions } from "./worker-versions.ts";

type LaunchLike = {
  profileId: string;
  status: string;
  updatedAt: string;
  createdAt: string;
  archivedAt?: string | null;
};

export const ACTIVE_LAUNCH_STATUSES = ["pending", "starting", "running"];

export function isActiveLaunch(launch: { status: string }): boolean {
  return ACTIVE_LAUNCH_STATUSES.includes(launch.status);
}

/**
 * The running launches of a setup that a relaunch replaces. One that was started for a
 * single run is left alone: stopping it would end that run, and nothing would replace it.
 */
export function launchesToReplace<T extends { profileId: string; status: string; singleExecution?: boolean }>(
  launches: readonly T[],
  profileId: string,
): T[] {
  return launches.filter((launch) => launch.profileId === profileId && isActiveLaunch(launch) && !launch.singleExecution);
}

/** Only fresh failures raise the alarm. Old ones stay in History, where they are a record. */
export const FRESH_FAILURE_MS = 15 * 60 * 1000;

export function freshFailedLaunches<T extends LaunchLike>(launches: T[], now = Date.now()): T[] {
  return launches.filter(
    (item) =>
      item.status === "failed" &&
      !item.archivedAt &&
      now - new Date(item.updatedAt).getTime() < FRESH_FAILURE_MS,
  );
}

/** The newest launch of each profile that has not been archived, keyed by profile id. */
export function lastLaunchByProfile<T extends LaunchLike>(launches: T[]): Map<string, T> {
  const latest = new Map<string, T>();
  for (const item of launches) {
    if (item.archivedAt) continue;
    const current = latest.get(item.profileId);
    if (!current || new Date(item.createdAt).getTime() > new Date(current.createdAt).getTime()) {
      latest.set(item.profileId, item);
    }
  }
  return latest;
}

const LAUNCHER_UNREACHABLE = /worker launcher request failed|launcher.*error sending request|no worker launcher/i;

/** True when the error says no launcher answered, so starting the worker by hand is the way on. */
export function isLauncherUnreachable(error: string): boolean {
  return LAUNCHER_UNREACHABLE.test(error);
}

export type LaunchErrorParts = {
  /** One plain sentence for the row. */
  summary: string;
  /** The launcher's own words, when they add something the summary leaves out. */
  detail?: string;
  /** No launcher answered: starting the worker by hand is the way on. */
  launcherUnreachable: boolean;
};

/**
 * A launch error as the launcher reported it is a transport line wrapping a JSON body
 * wrapping a tool's stderr. Say what happened in one sentence and keep the rest as detail.
 */
export function launchErrorParts(error: string): LaunchErrorParts {
  const raw = error.trim();
  if (isLauncherUnreachable(raw)) {
    return {
      summary:
        "ORBIT could not reach a worker launcher, so nothing was started. Start this worker by hand, or configure the launcher.",
      detail: raw,
      launcherUnreachable: true,
    };
  }
  const wrapped = /^worker launcher returned (\d{3})[^:]*:\s*([\s\S]*)$/i.exec(raw);
  if (!wrapped) return { summary: raw, launcherUnreachable: false };

  let inner = wrapped[2].trim();
  try {
    const body: unknown = JSON.parse(inner);
    if (body && typeof body === "object") {
      const message = (body as { error?: unknown; message?: unknown }).error ?? (body as { message?: unknown }).message;
      if (typeof message === "string" && message.trim()) inner = message.trim();
    }
  } catch {
    // Not JSON: the launcher's text is the detail as it stands.
  }
  // "kubectl create failed: error: …" names the step that failed before the first colon.
  const step = /^([^:]{3,60}?)\s*:/.exec(inner)?.[1];
  const refused = /connection refused/i.test(inner);
  const summary = [
    step ? `The launcher could not start this worker: ${step}.` : "The launcher could not start this worker.",
    refused ? "The service it called refused the connection." : null,
  ]
    .filter(Boolean)
    .join(" ");
  return { summary, detail: inner || raw, launcherUnreachable: false };
}

export type PinnedTagState = "follows" | "current" | "older" | "newer" | "other";

const VERSION_TAG = /^v?\d+(\.\d+){1,3}(-[0-9A-Za-z.-]+)?$/;

/**
 * How a profile's image tag relates to the platform version. Only a tag that reads as an
 * older version is "older": `latest` or a branch name is just a different tag.
 */
export function pinnedTagState(tag: string | null | undefined, platformVersion: string | undefined): PinnedTagState {
  // A digest pins the content; the version is the tag before it.
  const pinned = (tag ?? "").trim().split("@")[0];
  if (!pinned) return "follows";
  if (!platformVersion) return "other";
  if (pinned.replace(/^v/, "") === platformVersion.replace(/^v/, "")) return "current";
  if (!VERSION_TAG.test(pinned)) return "other";
  const compared = compareVersions(pinned, platformVersion);
  return compared < 0 ? "older" : compared > 0 ? "newer" : "current";
}
