/**
 * The groups people ask about in the executions list. The Overview tiles, the menu and the
 * list use this one table, so a number and the list it opens are the same runs (#966).
 * Kept free of imports so plain `node --test` tests can load it.
 */
export type RunFilter = "all" | "active" | "queued" | "running" | "awaiting_approval" | "succeeded" | "failed" | "cancelled";

interface RunFilterDef {
  value: RunFilter;
  label: string;
  /** What the API is asked. A run that waits for a person is "running" to its worker. */
  query: { status?: string; waiting?: boolean };
}

/** Every status belongs to one group, so no run is out of reach. */
export const RUN_FILTERS: readonly RunFilterDef[] = [
  { value: "all", label: "All", query: {} },
  { value: "queued", label: "Queued", query: { status: "queued" } },
  { value: "running", label: "Running", query: { status: "dispatched,running", waiting: false } },
  { value: "awaiting_approval", label: "Waiting for approval", query: { waiting: true } },
  { value: "succeeded", label: "Succeeded", query: { status: "succeeded" } },
  { value: "failed", label: "Failed", query: { status: "failed,timed_out" } },
  { value: "cancelled", label: "Cancelled", query: { status: "cancelled,rejected" } },
];

/** Everything that has not ended. Reached from a link only, and shown while it is chosen. */
const ACTIVE_FILTER: RunFilterDef = {
  value: "active",
  label: "Not finished",
  query: { status: "queued,dispatched,running,awaiting_approval" },
};

/** Addresses from before the groups existed keep working. */
const OTHER_NAMES: Record<string, RunFilter> = {
  dispatched: "running",
  waiting: "awaiting_approval",
  timed_out: "failed",
  rejected: "cancelled",
};

export function runFilter(param: string | null | undefined): RunFilterDef {
  const name = OTHER_NAMES[param ?? ""] ?? param;
  return [...RUN_FILTERS, ACTIVE_FILTER].find((item) => item.value === name) ?? RUN_FILTERS[0];
}

export function runFilterOptions(current: RunFilter): readonly RunFilterDef[] {
  return current === "active" ? [RUN_FILTERS[0], ACTIVE_FILTER, ...RUN_FILTERS.slice(1)] : RUN_FILTERS;
}

export const PERIODS = [
  { value: "", label: "Any time", hours: null },
  { value: "24h", label: "Last 24 hours", hours: 24 },
  { value: "7d", label: "Last 7 days", hours: 24 * 7 },
  { value: "30d", label: "Last 30 days", hours: 24 * 30 },
] as const;

export type Period = (typeof PERIODS)[number]["value"];

export function periodParam(value: string | null | undefined): Period {
  return PERIODS.find((item) => item.value === value)?.value ?? "";
}

/** The start of a period, as the API reads it. */
export function periodSince(period: Period, now: Date = new Date()): string | undefined {
  const hours = PERIODS.find((item) => item.value === period)?.hours;
  return hours ? new Date(now.getTime() - hours * 3_600_000).toISOString() : undefined;
}

export function runsHref(filter: RunFilter, options: { period?: Period; archivedToo?: boolean } = {}): string {
  const params = new URLSearchParams();
  if (filter !== "all") params.set("status", filter);
  if (options.period) params.set("period", options.period);
  if (options.archivedToo) params.set("view", "all");
  const query = params.toString();
  return query ? `/executions?${query}` : "/executions";
}

export interface RunCounts {
  running: number;
  queued: number;
  waiting: number;
}

/** "2 running, 3 queued"; empty at zero. */
export function runCountsText(counts: Pick<RunCounts, "running" | "queued">): string {
  return [
    counts.running > 0 ? `${counts.running} running` : null,
    counts.queued > 0 ? `${counts.queued} queued` : null,
  ]
    .filter(Boolean)
    .join(", ");
}
