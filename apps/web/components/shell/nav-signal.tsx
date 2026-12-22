import { StatusGlyph } from "@/components/ui/status";
import { waitingOn, type NavEntry, type NavSignals } from "@/lib/navigation";
import { runCountsText } from "@/lib/run-filters";

/** How many things wait for a decision. Nothing at zero. */
export function WaitingCount({ count }: { count: number }) {
  if (count <= 0) return null;
  return (
    <span className="tabular min-w-5 rounded-full bg-warning px-1.5 text-center text-xs font-semibold leading-5 text-ink">
      <span aria-hidden>{count > 99 ? "99+" : count}</span>
      <span className="sr-only">{count} waiting</span>
    </span>
  );
}

/** What the menu says beside an entry: something waits, runs, or cannot run. */
export function NavSignal({ entry, signals }: { entry: NavEntry; signals: NavSignals }) {
  const waiting = waitingOn(entry.pages.map((page) => page.href), signals);
  if (waiting > 0) return <WaitingCount count={waiting} />;
  const runs = { running: signals.runningExecutions, queued: signals.queuedExecutions };
  if (entry.id === "executions" && runs.running + runs.queued > 0) {
    return (
      <span className="tabular inline-flex items-center gap-2.5 text-xs font-medium" title={runCountsText(runs)}>
        {runs.running > 0 ? (
          <span aria-hidden className="inline-flex items-center gap-1.5 text-info">
            <StatusGlyph shape="orbiting" tone="info" />
            {runs.running}
          </span>
        ) : null}
        {runs.queued > 0 ? (
          <span aria-hidden className="inline-flex items-center gap-1.5 text-ink-muted">
            <StatusGlyph shape="dashed" tone="neutral" />
            {runs.queued}
          </span>
        ) : null}
        <span className="sr-only">{runCountsText(runs)}</span>
      </span>
    );
  }
  if (entry.id === "settings" && signals.noWorkerOnline) {
    return (
      <span title="No worker is online" className="inline-flex">
        <StatusGlyph shape="alert" tone="warning" />
        <span className="sr-only">No worker is online</span>
      </span>
    );
  }
  return null;
}
