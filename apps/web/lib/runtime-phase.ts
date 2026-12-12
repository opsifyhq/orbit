/**
 * What a 24/7 runtime is doing, as the API reports it (`phase`, from
 * `crates/orbit-domain/src/runtime.rs`). `status` is the stored lifecycle; `phase`
 * refines it with `starting` and `degraded`.
 */
export const RUNTIME_PHASES = ["starting", "running", "degraded", "stopping", "stopped"] as const;
export type RuntimePhase = (typeof RUNTIME_PHASES)[number];

export type RuntimeView = {
  status: string;
  phase?: string | null;
  phaseReason?: string | null;
};

/** The phase to show. An API that does not send one yet is read by its status. */
export function runtimePhase(runtime: RuntimeView): RuntimePhase {
  const known = (value?: string | null): RuntimePhase | undefined =>
    RUNTIME_PHASES.find((phase) => phase === value);
  return known(runtime.phase) ?? known(runtime.status) ?? "stopped";
}

/** The callout tone: trouble and a pending stop stand out, a stopped runtime recedes. */
export function runtimeTone(phase: RuntimePhase): "info" | "warning" | "neutral" {
  if (phase === "degraded" || phase === "stopping") return "warning";
  return phase === "stopped" ? "neutral" : "info";
}

/** Restart acts on a running runtime only: one that is stopping is not revived. */
export function canRestartRuntime(runtime: RuntimeView): boolean {
  return runtime.status === "running";
}

/** The reason as a sentence of its own, or nothing. */
export function runtimeReason(runtime: RuntimeView): string {
  const reason = runtime.phaseReason?.trim();
  if (!reason) return "";
  return `${reason.charAt(0).toUpperCase()}${reason.slice(1)}${/[.!?]$/.test(reason) ? "" : "."}`;
}
