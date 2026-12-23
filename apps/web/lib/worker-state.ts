/** What the Workers page says about a worker that has reported a heartbeat. */
export type WorkerState = "live" | "stale" | "offline";

type Reported = { live: boolean; tokenRevokedAt?: string | null; tokenExpiresAt?: string | null };

/**
 * A worker that is not live is offline when its token no longer works (Stop revokes it), and
 * stale when its token is fine but its heartbeat stopped. Only a stale one asks for attention.
 */
export function workerState(worker: Reported, now: number = Date.now()): WorkerState {
  if (worker.live) return "live";
  if (worker.tokenRevokedAt) return "offline";
  return worker.tokenExpiresAt && Date.parse(worker.tokenExpiresAt) <= now ? "offline" : "stale";
}

type Launched = { workerId?: string | null };

/**
 * The workers of a setup that none of its active launches accounts for. One whose token was
 * revoked is on its way out and not listed. `ended` marks a worker that a launch started and
 * that outlived it: nobody started that one by hand.
 */
export function workersWithoutLaunch<W extends { workerId: string; tokenRevokedAt?: string | null }>(
  workers: readonly W[],
  active: readonly Launched[],
  launches: readonly Launched[],
): Array<{ worker: W; ended: boolean }> {
  return workers
    .filter((worker) => !worker.tokenRevokedAt && !active.some((launch) => launch.workerId === worker.workerId))
    .map((worker) => ({ worker, ended: launches.some((launch) => launch.workerId === worker.workerId) }));
}
