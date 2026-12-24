"use client";

import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import Link from "next/link";
import { usePathname, useRouter, useSearchParams } from "next/navigation";
import { ChevronRight, SlidersHorizontal } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Markdown } from "@/components/ui/markdown";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { StatusGlyph } from "@/components/ui/status";
import { Switch } from "@/components/ui/switch";
import {
  DEFAULT_EVENT_FILTERS,
  EFFECT_FILTERS,
  EVENT_TYPE_FILTERS,
  eventEffect,
  eventFilterParams,
  filterEvents,
  groupTimelineEvents,
  parseEventFilters,
  sameTimelineGroup,
  toolOptions,
  type EventFilters,
  type TimelineEventGroup,
} from "@/lib/execution-event-filters";
import { describeEvent, isKeyEvent } from "@/lib/execution-events";
import { useConnections } from "@/lib/queries";
import type { ExecutionEventRecord } from "@/lib/types";
import { timelineControlsShown } from "@/lib/run-view";
import { cn, formatDateTime, plural, relativeTime } from "@/lib/utils";

/**
 * The execution timeline, shared by every view that shows a run's events.
 * Filters are presentation only: the event list and its sequence are untouched,
 * and the chosen filters live in the URL so they survive reloads and live tailing.
 */
export function ExecutionTimeline({
  events,
  active,
  connected,
  status,
  pendingApproval,
  closing,
}: {
  events: ExecutionEventRecord[];
  active: boolean;
  connected: boolean;
  status: string;
  pendingApproval: boolean;
  /**
   * How the run ended when no event records it (a run cancelled while it waited leaves
   * none). Shown as the last line of the story.
   */
  closing?: string;
}) {
  const router = useRouter();
  const pathname = usePathname();
  const searchParams = useSearchParams();
  const filters = useMemo(
    () => parseEventFilters(new URLSearchParams(searchParams.toString())),
    [searchParams],
  );
  const [showAll, setShowAll] = useState(false);
  const [groupRepeats, setGroupRepeats] = useState(true);
  const [expandedGroups, setExpandedGroups] = useState<Set<string>>(() => new Set());
  const [follow, setFollow] = useState(true);
  const logRef = useRef<HTMLDivElement>(null);
  // Follow keeps a live run pinned to its newest line; a finished run opens at the start.
  const liveNow = useRef(false);
  liveNow.current = active;

  const { visible, hiddenCount } = useMemo(
    () => filterEvents(events, filters, isKeyEvent, showAll),
    [events, filters, showAll],
  );
  // The Story view and the filters hide events for different reasons; say which.
  const hiddenByFilters = useMemo(
    () => events.length - filterEvents(events, filters, isKeyEvent, true).visible.length,
    [events, filters],
  );
  const hiddenByStory = hiddenCount - hiddenByFilters;
  // Every width keeps the view switch, filters and search behind one button, so the events
  // lead. A short run has none of it: there is nothing to narrow down.
  const [filtersOpen, setFiltersOpen] = useState(false);
  const entries = useMemo(() => groupTimelineEvents(visible, groupRepeats), [visible, groupRepeats]);
  const choices = useMemo(() => toolOptions(events), [events]);
  const hasEffects = useMemo(
    () => events.some((event) => eventEffect(event) !== "none"),
    [events],
  );

  function updateFilters(next: EventFilters) {
    const query = new URLSearchParams(searchParams.toString());
    for (const key of ["events", "tool", "effect"]) query.delete(key);
    for (const [key, value] of Object.entries(eventFilterParams(next))) query.set(key, value);
    const search = query.toString();
    router.replace(search ? `${pathname}?${search}` : pathname, { scroll: false });
  }

  function clearFilters() {
    updateFilters(DEFAULT_EVENT_FILTERS);
  }

  // The text field keeps its own value and writes to the URL after a pause. Bound
  // straight to the URL it lost every trailing space (the URL value is trimmed) and
  // navigated on each keystroke.
  const [toolText, setToolText] = useState(filters.tool);
  const latestFilters = useRef(filters);
  latestFilters.current = filters;
  const lastWrittenTool = useRef(filters.tool);
  useEffect(() => {
    // Our own write arriving back (after more was typed) must not undo the typing; only
    // a change from outside the field (Clear filters, back button) replaces the text.
    if (filters.tool === lastWrittenTool.current) return;
    lastWrittenTool.current = filters.tool;
    setToolText(filters.tool);
  }, [filters.tool]);
  useEffect(() => {
    const next = toolText.trim();
    if (next === latestFilters.current.tool) return;
    const timer = window.setTimeout(() => {
      lastWrittenTool.current = next;
      updateFilters({ ...latestFilters.current, tool: next });
    }, 250);
    return () => window.clearTimeout(timer);
    // `updateFilters` reads the current URL when it runs; only typing should schedule it.
  }, [toolText]);

  // Stable, so memoised rows and groups are not rendered again on every stream flush.
  const toggleGroup = useCallback((key: string) => {
    setExpandedGroups((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  useEffect(() => {
    if (follow && liveNow.current && logRef.current) {
      logRef.current.scrollTop = logRef.current.scrollHeight;
    }
  }, [visible.length, follow, groupRepeats]);

  const activeFilterCount =
    (filters.type !== "all" ? 1 : 0) + (filters.tool ? 1 : 0) + (filters.effect !== "all" ? 1 : 0);
  const hasFilters = activeFilterCount > 0;
  const controls = timelineControlsShown(events.length, { filtered: hasFilters, showingEverything: showAll });

  // What a screen reader hears while the run is live: a count, at most every few seconds.
  const [announcedCount, setAnnouncedCount] = useState(events.length);
  const pendingCount = useRef(events.length);
  pendingCount.current = events.length;
  useEffect(() => {
    if (!active) {
      setAnnouncedCount(pendingCount.current);
      return;
    }
    const timer = window.setInterval(() => setAnnouncedCount(pendingCount.current), 5000);
    return () => window.clearInterval(timer);
  }, [active]);

  const groupRepeatsSwitch = (
    <label className="flex cursor-pointer items-center gap-2 text-[13px] text-muted-foreground">
      <Switch checked={groupRepeats} onCheckedChange={setGroupRepeats} aria-label="Group repeated tool calls" />
      Group repeats
    </label>
  );

  return (
    <Card className="min-w-0 overflow-hidden">
      <CardHeader className="flex-col gap-3 border-b sm:flex-row sm:items-center sm:justify-between">
        <div>
          <CardTitle as="h2" className="flex items-center gap-2">
            Timeline
            {connected && active ? (
              <span className="inline-flex items-center gap-1.5 text-xs font-medium text-info">
                <StatusGlyph shape="orbiting" tone="info" /> Live
              </span>
            ) : null}
          </CardTitle>
          <p className="mt-0.5 text-[13px] text-muted-foreground">
            {events.length === 0
              ? "No events yet"
              : `${
                  visible.length === events.length
                    ? plural(events.length, "event")
                    : `${visible.length} of ${plural(events.length, "event")} shown`
                }, last event ${lastEventTime(events.at(-1)!.createdAt)}`}
          </p>
          <p className="sr-only" role="status">
            {announcedCount ? `${announcedCount} timeline events${active ? " so far" : ""}` : ""}
          </p>
        </div>
        {controls ? (
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            {active ? (
              <label className="flex cursor-pointer items-center gap-2 text-[13px] text-muted-foreground">
                <Switch checked={follow} onCheckedChange={setFollow} aria-label="Follow new events" />
                Follow
              </label>
            ) : null}
            <Button
              variant="outline"
              size="sm"
              aria-expanded={filtersOpen}
              aria-controls="execution-timeline-filters"
              onClick={() => setFiltersOpen((open) => !open)}
            >
              <SlidersHorizontal /> Filters
              {activeFilterCount + (showAll ? 1 : 0) ? (
                <span className="tabular">({activeFilterCount + (showAll ? 1 : 0)})</span>
              ) : null}
            </Button>
          </div>
        ) : null}
      </CardHeader>

      {controls ? (
      <div
        id="execution-timeline-filters"
        className={cn("space-y-3 border-b px-4 py-3 sm:px-5", !filtersOpen && "hidden")}
      >
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <Segmented
            label="Event detail"
            size="sm"
            value={showAll ? "all" : "key"}
            onChange={(value) => setShowAll(value === "all")}
            options={[
              { value: "key", label: "Story" },
              { value: "all", label: "Everything" },
            ]}
          />
          {groupRepeatsSwitch}
        </div>
        <div className="min-w-0">
          <p className="mb-1.5 text-[13px] font-medium">Event type</p>
          <Segmented
            label="Event type"
            size="sm"
            className="w-full flex-wrap sm:w-auto"
            value={filters.type}
            onChange={(type) => updateFilters({ ...filters, type })}
            options={EVENT_TYPE_FILTERS.map((option) => ({ value: option.value, label: option.label }))}
          />
        </div>
        <div className="grid min-w-0 grid-cols-1 gap-2 sm:grid-cols-2">
          <div className="min-w-0">
            <label htmlFor="event-tool-filter" className="mb-1.5 block text-[13px] font-medium">
              Tool or action
            </label>
            <Input
              id="event-tool-filter"
              list="event-tool-choices"
              value={toolText}
              onChange={(event) => setToolText(event.target.value)}
              placeholder="Search name, capability, connector"
              autoComplete="off"
            />
            <datalist id="event-tool-choices">
              {choices.map((choice) => (
                <option key={choice.value} value={choice.value} label={choice.label} />
              ))}
            </datalist>
          </div>
          {hasEffects ? (
            <div className="min-w-0">
              <label htmlFor="event-effect-filter" className="mb-1.5 block text-[13px] font-medium">
                Effect
              </label>
              <Select
                id="event-effect-filter"
                value={filters.effect}
                onChange={(event) => updateFilters({ ...filters, effect: event.target.value as EventFilters["effect"] })}
              >
                {EFFECT_FILTERS.map((option) => (
                  <option key={option.value} value={option.value}>
                    {option.label}
                  </option>
                ))}
              </Select>
            </div>
          ) : null}
        </div>
        <details className="text-[13px] text-muted-foreground">
          <summary className="w-fit cursor-pointer rounded font-medium text-primary hover:underline">
            How filters work
          </summary>
          <div className="mt-2 space-y-1 rounded-lg border bg-subtle p-3">
            <p>
              <span className="font-medium text-foreground">Story</span> shows the run&apos;s key
              events; <span className="font-medium text-foreground">Everything</span> adds debug logs
              and bookkeeping. Event type, tool/action text and effect narrow either view further.
            </p>
            <p>
              Tool text matches tool and capability names, connectors, connections and event
              messages. Repeated calls fold into a row you can expand; errors and approvals never do.
              Filters stay in the URL and keep applying as new events arrive.
            </p>
          </div>
        </details>
      </div>
      ) : null}

      <div
        ref={logRef}
        className="max-h-[620px] min-h-[180px] overflow-y-auto px-4 py-1 sm:px-5"
        tabIndex={0}
        role="log"
        // A live run can emit dozens of events a second and a filter change swaps the
        // whole list: the summary line above announces progress instead.
        aria-live="off"
        aria-label="Execution timeline"
      >
        {entries.length === 0 ? (
          <div className="py-12 text-center text-sm text-muted-foreground">
            <p>
              {events.length === 0
                ? active
                  ? "Waiting for the harness to report."
                  : closing
                    ? "Nothing ran."
                    : "No events were recorded."
                : hasFilters
                  ? "Nothing matches these filters."
                  : `No key events${active ? " yet" : ""}. The rest is debug logs and bookkeeping.`}
            </p>
            {events.length > 0 ? (
              <button
                type="button"
                className="mt-2 rounded font-medium text-primary underline-offset-4 hover:underline"
                onClick={hasFilters ? clearFilters : () => setShowAll(true)}
              >
                {hasFilters ? "Clear filters" : "Show everything"}
              </button>
            ) : null}
          </div>
        ) : (
          entries.map((entry) =>
            entry.kind === "group" ? (
              <EventGroup
                key={`group-${entry.events[0].seq}`}
                group={entry}
                groupId={String(entry.events[0].seq)}
                expanded={expandedGroups.has(String(entry.events[0].seq))}
                onToggle={toggleGroup}
              />
            ) : (
              <EventLine key={entry.event.seq} event={entry.event} />
            ),
          )
        )}
      </div>

      {closing && !active ? (
        <div className="flex items-center gap-2 border-t bg-subtle px-4 py-2.5 text-[13px] text-muted-foreground sm:px-5">
          <StatusGlyph shape="ring" tone="neutral" />
          {closing}
        </div>
      ) : null}
      {active && events.length > 0 ? (
        <div className="flex items-center gap-2 border-t bg-subtle px-4 py-2.5 text-[13px] text-muted-foreground sm:px-5">
          <StatusGlyph shape={pendingApproval ? "paused" : "orbiting"} tone={pendingApproval ? "warning" : "info"} />
          {pendingApproval
            ? "Paused until someone approves or rejects the action above."
            : status === "queued"
              ? "Back in the queue."
              : status === "dispatched"
                ? `A worker picked it up and is starting the harness. Last activity ${relativeTime(events.at(-1)!.createdAt)}.`
                : `The agent is working. Last activity ${relativeTime(events.at(-1)!.createdAt)}.`}
        </div>
      ) : null}
      {hiddenCount > 0 ? (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t bg-subtle px-4 py-2.5 text-[13px] text-muted-foreground sm:px-5">
          <span className="tabular">
            {[
              hiddenByStory > 0 ? `${plural(hiddenByStory, "debug and bookkeeping event")} not shown` : null,
              hiddenByFilters > 0 ? `${plural(hiddenByFilters, "event")} hidden by filters` : null,
            ]
              .filter(Boolean)
              .join(", ")}
            .
          </span>
          <span className="ml-auto flex items-center gap-3">
            {hiddenByStory > 0 ? (
              <button
                type="button"
                className="font-medium text-primary underline-offset-4 hover:underline"
                onClick={() => setShowAll(true)}
              >
                Show everything
              </button>
            ) : null}
            {hasFilters ? (
              <button
                type="button"
                className="font-medium text-primary underline-offset-4 hover:underline"
                onClick={clearFilters}
              >
                Clear filters
              </button>
            ) : null}
          </span>
        </div>
      ) : null}
    </Card>
  );
}

// Rows are memoised: a live run flushes new events every 50 ms, and without this
// each flush rendered every row again (5,000 rows in "Everything" on a long run).
// Event objects keep their identity across flushes, so only new rows render.
// `content-visibility: auto` lets the browser skip layout and paint for rows outside
// the scroll box, which does the job of windowing without a list library.
const ROW_VISIBILITY = "[content-visibility:auto] [contain-intrinsic-size:auto_2.75rem]";

type EventGroupProps = {
  group: TimelineEventGroup;
  groupId: string;
  expanded: boolean;
  onToggle: (groupId: string) => void;
};

const EventGroup = memo(
  function EventGroup({ group, groupId, expanded, onToggle }: EventGroupProps) {
  return (
    <div className={cn("border-b border-border/70 last:border-b-0", ROW_VISIBILITY)}>
      <button
        type="button"
        onClick={() => onToggle(groupId)}
        aria-expanded={expanded}
        className="flex w-full min-h-9 items-center justify-between gap-2 py-2 text-left text-[13px] font-medium text-muted-foreground hover:text-foreground"
      >
        <span className="inline-flex min-w-0 items-center gap-1.5">
          <ChevronRight
            aria-hidden="true"
            className={cn("h-3.5 w-3.5 shrink-0 transition-transform", expanded && "rotate-90")}
          />
          <span className="truncate">{group.label}</span>
          <span className="tabular shrink-0">× {group.events.length}</span>
        </span>
        <span className="shrink-0 text-xs font-normal">repeated calls</span>
      </button>
      {expanded ? (
        <div className="pl-2 sm:pl-6">
          {group.events.map((event) => (
            <EventLine key={event.seq} event={event} />
          ))}
        </div>
      ) : null}
    </div>
  );
  },
  (previous, next) =>
    previous.groupId === next.groupId &&
    previous.expanded === next.expanded &&
    previous.onToggle === next.onToggle &&
    sameTimelineGroup(previous.group, next.group),
);

const TONE_TEXT: Record<string, string> = {
  plain: "text-foreground",
  muted: "text-muted-foreground",
  agent: "text-foreground",
  action: "text-foreground",
  warning: "text-warning",
  danger: "text-destructive",
  success: "text-success",
};

const LABEL_TEXT: Record<string, string> = {
  plain: "text-muted-foreground",
  muted: "text-muted-foreground",
  agent: "text-primary",
  action: "text-info",
  warning: "text-warning",
  danger: "text-destructive",
  success: "text-success",
};

/**
 * What the agent said along the way, rendered as Markdown like its final answer.
 * Long messages fold to a few lines so one report cannot push the rest of the timeline
 * out of view; the full text is one click away.
 */
function AgentProse({ text }: { text: string }) {
  const [expanded, setExpanded] = useState(false);
  const [overflows, setOverflows] = useState(false);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const node = ref.current;
    if (!node) return;
    const measure = () => setOverflows(node.scrollHeight > node.clientHeight + 4);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [text]);

  return (
    <div>
      <div
        ref={ref}
        className={cn(
          "relative",
          !expanded && "max-h-56 overflow-hidden",
          !expanded &&
            overflows &&
            "after:pointer-events-none after:absolute after:inset-x-0 after:bottom-0 after:h-12 after:bg-gradient-to-t after:from-card after:to-transparent",
        )}
      >
        <Markdown className="text-[13px]">{text}</Markdown>
      </div>
      {overflows || expanded ? (
        <button
          type="button"
          onClick={() => setExpanded((value) => !value)}
          aria-expanded={expanded}
          className="mt-1 rounded text-xs font-medium text-primary hover:underline"
        >
          {expanded ? "Show less" : "Show all"}
        </button>
      ) : null}
    </div>
  );
}

const EventLine = memo(function EventLine({ event }: { event: ExecutionEventRecord }) {
  const view = describeEvent(event);
  const hasData = Boolean(event.data && typeof event.data === "object" && Object.keys(event.data).length);

  return (
    <div
      className={cn(
        "grid grid-cols-[4.25rem_minmax(0,1fr)] gap-x-3 border-b border-border/70 py-2.5 text-[13px] last:border-b-0 sm:grid-cols-[4.25rem_4.75rem_minmax(0,1fr)]",
        ROW_VISIBILITY,
      )}
    >
      <time
        className="tabular pt-px font-mono text-xs text-muted-foreground"
        dateTime={event.createdAt}
        title={formatDateTime(event.createdAt)}
      >
        {formatClock(event.createdAt)}
      </time>
      <span className={cn("hidden pt-px text-xs font-medium sm:block", LABEL_TEXT[view.tone])}>{view.label}</span>
      <div className="min-w-0">
        <div className="flex flex-wrap items-start gap-x-2 gap-y-1">
          {view.prose ? (
            <div className="min-w-0 flex-1">
              <span className={cn("text-xs font-medium sm:hidden", LABEL_TEXT[view.tone])}>{view.label}</span>
              <AgentProse text={view.title} />
            </div>
          ) : (
            <p className={cn("min-w-0 flex-1 break-words font-medium", TONE_TEXT[view.tone])}>
              <span className={cn("font-medium sm:hidden", LABEL_TEXT[view.tone])}>{view.label}: </span>
              {view.title}
            </p>
          )}
          {view.badge ? (
            <Badge
              variant={
                view.badge.tone === "success"
                  ? "success"
                  : view.badge.tone === "warning"
                    ? "warning"
                    : view.badge.tone === "danger"
                      ? "destructive"
                      : "secondary"
              }
            >
              {view.badge.text}
            </Badge>
          ) : null}
        </div>
        {view.detail ? <p className="mt-0.5 break-words text-muted-foreground">{view.detail}</p> : null}
        {view.connectionId ? <FailedConnection id={view.connectionId} /> : null}
        {hasData ? <EventData data={event.data} /> : null}
      </div>
    </div>
  );
});

/** The connection a failed call used. Nothing for someone who may not see it. */
function FailedConnection({ id }: { id: string }) {
  const connection = useConnections().data?.find((item) => item.id === id);
  if (!connection) return null;
  return (
    <p className="mt-0.5 text-muted-foreground">
      Connection:{" "}
      <Link href={`/connections/${id}`} className="font-medium text-foreground underline underline-offset-4">
        {connection.name}
      </Link>
    </p>
  );
}

/** The raw event data, formatted only once someone opens it. */
function EventData({ data }: { data: unknown }) {
  const [open, setOpen] = useState(false);
  return (
    <details className="mt-1" onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary className="w-fit cursor-pointer select-none rounded text-xs text-muted-foreground hover:text-foreground">
        Details
      </summary>
      {open ? (
        <pre className="code-block mt-1.5 max-h-64 whitespace-pre-wrap">{JSON.stringify(data, null, 2)}</pre>
      ) : null}
    </details>
  );
}

/** "just now" and "2 minutes ago" read better than "now" after "last event". */
function lastEventTime(value: string): string {
  const age = Date.now() - new Date(value).getTime();
  return age < 10_000 ? "just now" : relativeTime(value);
}

function formatClock(value: string): string {
  return new Date(value).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    // `hour12: false` renders midnight as 24:xx in some locales.
    hourCycle: "h23",
  });
}
