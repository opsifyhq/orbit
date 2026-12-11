"use client";

import type { ReactNode } from "react";
import { Search, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { cn } from "@/lib/utils";

/**
 * The registry list pattern shared by Agents, Agent teams and Skills: a search field
 * and a filter, a selection bar for bulk actions, rows with aligned columns (name,
 * status, details, updated) that collapse to one block on a phone, and a count.
 *
 * Every row uses this grid so the header lines up with its cells, including the
 * checkbox column.
 */
// Columns follow the list's own width (container queries on `ListCard`), not the
// viewport: with the sidebar open a tablet-wide window leaves the list little room, and
// fixed detail columns used to squeeze names to a few letters (#456). Below 40rem a row
// is one block; from 40rem the updated column appears; from 60rem the details column.
// Class names are written out in full so Tailwind finds them.
export const LIST_GRID =
  "grid grid-cols-[auto_minmax(0,1fr)_auto] items-start gap-x-3 gap-y-2 px-4 sm:px-5 [@container(min-width:40rem)]:items-center [@container(min-width:40rem)]:grid-cols-[1.5rem_minmax(0,1fr)_8.5rem_6.5rem] [@container(min-width:40rem)]:gap-x-4 [@container(min-width:60rem)]:grid-cols-[1.5rem_minmax(0,1fr)_9rem_13rem_6.5rem]";

/** With an extra Team & access column: status/access at 40rem, details at 60rem. */
export const LIST_GRID_ACCESS =
  "grid grid-cols-[auto_minmax(0,1fr)_auto] items-start gap-x-3 gap-y-2 px-4 sm:px-5 [@container(min-width:40rem)]:items-center [@container(min-width:40rem)]:grid-cols-[1.5rem_minmax(0,1fr)_8.5rem_10rem_6.5rem] [@container(min-width:40rem)]:gap-x-4 [@container(min-width:60rem)]:grid-cols-[1.5rem_minmax(0,1fr)_9rem_10rem_13rem_6.5rem]";

export const LIST_GRID_PLAIN_ACCESS =
  "grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3 gap-y-2 px-4 sm:px-5 [@container(min-width:40rem)]:items-center [@container(min-width:40rem)]:grid-cols-[minmax(0,1fr)_8.5rem_10rem_6.5rem] [@container(min-width:40rem)]:gap-x-4 [@container(min-width:60rem)]:grid-cols-[minmax(0,1fr)_9rem_10rem_13rem_6.5rem]";

/** The same columns without the checkbox, for lists with no bulk actions (Team runs, Outputs). */
export const LIST_GRID_PLAIN =
  "grid grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3 gap-y-2 px-4 sm:px-5 [@container(min-width:40rem)]:items-center [@container(min-width:40rem)]:grid-cols-[minmax(0,1fr)_8.5rem_6.5rem] [@container(min-width:40rem)]:gap-x-4 [@container(min-width:60rem)]:grid-cols-[minmax(0,1fr)_9rem_13rem_6.5rem]";

/** Classes for the whole-row link on a row's name. */
export const ROW_LINK =
  "truncate text-sm font-semibold after:absolute after:inset-0 focus-visible:outline-none focus-visible:after:outline focus-visible:after:outline-2 focus-visible:after:-outline-offset-2 focus-visible:after:outline-ring";

/**
 * Search first, then filters. From `md` the controls share a row and wrap onto the next
 * one when there is no room, so a filter is never clipped and the page never scrolls
 * sideways. `wrap` is accepted for older callers; wrapping is now always on.
 */
export function ListToolbar({ children }: { children: ReactNode; wrap?: boolean }) {
  return <div className="flex min-w-0 flex-col gap-3 md:flex-row md:flex-wrap md:items-center">{children}</div>;
}

export function SearchField({
  value,
  onChange,
  placeholder,
  label,
}: {
  value: string;
  onChange: (value: string) => void;
  placeholder: string;
  label: string;
}) {
  return (
    // Grows into spare room on the row (up to 28rem) so placeholders are not cut short;
    // when the filters do not fit beside it they wrap to the next line.
    <div className="relative min-w-0 md:max-w-md md:flex-[1_1_22rem]">
      <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
      <Input
        type="search"
        className={cn("pl-9 [&::-webkit-search-cancel-button]:hidden", value ? "pr-9" : "pr-3")}
        placeholder={placeholder}
        aria-label={label}
        value={value}
        onChange={(event) => onChange(event.target.value)}
      />
      {value ? (
        <button
          type="button"
          aria-label="Clear filter"
          onClick={() => onChange("")}
          className="absolute right-0.5 top-1/2 flex h-8 w-8 -translate-y-1/2 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      ) : null}
    </div>
  );
}

/** Shown once something is selected: select all shown, the bulk actions, clear. */
export function SelectionBar({
  count,
  allShownSelected,
  onSelectAllShown,
  onClear,
  noun,
  floating = false,
  children,
  className,
}: {
  /**
   * Floats the bar over the bottom of the page instead of placing it above the list, so
   * ticking the first row does not move the list under the pointer.
   */
  floating?: boolean;
  count: number;
  allShownSelected: boolean;
  onSelectAllShown: (checked: boolean) => void;
  onClear: () => void;
  /** Plural, for the select-all label: "agents". */
  noun: string;
  children: ReactNode;
  className?: string;
}) {
  if (!count) return null;
  return (
    <div
      role="region"
      aria-label={`${count} selected ${noun}`}
      className={cn(
        "flex flex-wrap items-center gap-3 rounded-lg border px-3 py-2.5",
        floating
          ? // Under the header on phones and tablets, where toasts and the tab bar own the
            // bottom edge; bottom left of the content on desktop, clear of the toasts.
            "fixed inset-x-3 top-[4rem] z-30 bg-card shadow-lg lg:inset-x-auto lg:bottom-6 lg:left-[18rem] lg:top-auto lg:w-max lg:max-w-[calc(100vw-20rem)]"
          : "bg-subtle",
      )}
    >

      <Checkbox
        aria-label={`Select all shown ${noun}`}
        checked={allShownSelected}
        indeterminate={!allShownSelected}
        onChange={(event) => onSelectAllShown(event.target.checked)}
      />
      <span className="text-[13px] font-medium">{count} selected</span>
      {children}
      <Button size="sm" variant="ghost" onClick={onClear}>
        Clear selection
      </Button>
    </div>
  );
}

/**
 * The list card with its column header. `columns` are the name, status, details and
 * updated labels. Set `selectable={false}` (and leave out each row's checkbox) for a list
 * without bulk actions, so rows do not keep an empty checkbox column. `selectAll` puts a
 * select-all checkbox above the row checkboxes; it shows a dash when only some are selected.
 *
 * The column labels are visual only: rows are list items, not table cells, so a row that
 * needs context for a screen reader says it in the cell (see `CellLabel`).
 */
export function ListCard({
  columns,
  accessColumn,
  selectable = true,
  selectAll,
  children,
}: {
  columns: [string, string, string, string];
  /** Optional Team & access column between status and details. */
  accessColumn?: string;
  selectable?: boolean;
  selectAll?: { checked: boolean; indeterminate: boolean; onChange: (checked: boolean) => void; label: string };
  children: ReactNode;
}) {
  const [name, status, details, updated] = columns;
  const withAccess = Boolean(accessColumn);
  return (
    <Card className="overflow-hidden [container-type:inline-size]">
      <div
        className={cn(
          selectable
            ? withAccess
              ? LIST_GRID_ACCESS
              : LIST_GRID
            : withAccess
              ? LIST_GRID_PLAIN_ACCESS
              : LIST_GRID_PLAIN,
          "hidden border-b bg-subtle py-2 text-xs font-medium text-muted-foreground [@container(min-width:40rem)]:grid",
        )}
      >
        {selectable ? (
          selectAll ? (
            <span className="flex">
              <Checkbox
                data-target="lg"
                aria-label={selectAll.label}
                checked={selectAll.checked}
                indeterminate={selectAll.indeterminate}
                onChange={(event) => selectAll.onChange(event.target.checked)}
              />
            </span>
          ) : (
            <span />
          )
        ) : null}
        <span aria-hidden>{name}</span>
        <span aria-hidden>{status}</span>
        {withAccess ? <span aria-hidden>{accessColumn}</span> : null}
        <span aria-hidden className="hidden [@container(min-width:60rem)]:block">
          {details}
        </span>
        <span aria-hidden className="text-right">
          {updated}
        </span>
      </div>
      <ul>{children}</ul>
    </Card>
  );
}

/**
 * One row. On a phone it is checkbox · name block · status; from `md` the details and
 * updated cells take their columns. The name cell holds the whole-row link. Without a
 * `checkbox` the row uses the plain grid, matching `ListCard selectable={false}`.
 */
export function ListRow({
  checkbox,
  name,
  status,
  access,
  details,
  updated,
  footer,
  selected = false,
}: {
  /** Tints the row while it is ticked. */
  selected?: boolean;
  checkbox?: ReactNode;
  name: ReactNode;
  status: ReactNode;
  /** Optional Team & access cell; when set, use ListCard accessColumn. */
  access?: ReactNode;
  details: ReactNode;
  updated: ReactNode;
  /** Actions under the row (outside the row link), e.g. restore an archived agent. */
  footer?: ReactNode;
}) {
  const withAccess = access !== undefined;
  return (
    <li className="group relative border-b last:border-b-0 has-[input[type=checkbox]:checked]:bg-primary/[0.06]">
      <div
        className={cn(
          checkbox
            ? withAccess
              ? LIST_GRID_ACCESS
              : LIST_GRID
            : withAccess
              ? LIST_GRID_PLAIN_ACCESS
              : LIST_GRID_PLAIN,
          "py-3.5 transition-colors",
          selected ? "bg-accent/40" : "group-hover:bg-muted/50",
        )}
      >
        {checkbox ? <div className="relative z-10 flex pt-0.5 [@container(min-width:40rem)]:pt-0">{checkbox}</div> : null}
        <div className="min-w-0">
          {name}
          {withAccess ? (
            // On a phone the team and its visibility badge share one line.
            <div className="mt-1.5 [@container(min-width:40rem)]:hidden [&>span]:flex [&>span]:min-w-0 [&>span]:items-center [&>span]:gap-2 [&>span>*]:mt-0 [&>span>*:first-child]:min-w-0">
              {access}
            </div>
          ) : null}
        </div>
        <div className="justify-self-end [@container(min-width:40rem)]:justify-self-start">{status}</div>
        {withAccess ? (
          <div className="hidden min-w-0 text-[13px] [@container(min-width:40rem)]:block">{access}</div>
        ) : null}
        <div className="hidden min-w-0 text-[13px] [@container(min-width:60rem)]:block">{details}</div>
        <p className="tabular hidden text-right text-[13px] text-muted-foreground [@container(min-width:40rem)]:block">{updated}</p>
      </div>
      {footer ? <div className="relative flex flex-wrap gap-2 px-4 pb-3.5 sm:px-5">{footer}</div> : null}
    </li>
  );
}

/** A column name for screen readers, read before a cell's value: "Last run: Failed". */
export function CellLabel({ children }: { children: ReactNode }) {
  return <span className="sr-only">{children}: </span>;
}

/** Select every row in the current filter/search result. */
export function SelectAllButton({
  count,
  selected,
  onSelectAll,
}: {
  count: number;
  selected: number;
  onSelectAll: () => void;
}) {
  if (!count || selected >= count) return null;
  return (
    <Button type="button" size="sm" variant="outline" onClick={onSelectAll}>
      Select all {count}
    </Button>
  );
}

/** Placeholder rows shaped like the rows that will load: name, a line under it, a status. */
export function ListSkeleton({ rows = 4 }: { rows?: number }) {
  return (
    <Card className="overflow-hidden" aria-busy="true" aria-label="Loading">
      {Array.from({ length: rows }).map((_, index) => (
        <div key={index} className="flex items-start gap-3 border-b px-4 py-3.5 last:border-b-0 sm:px-5">
          <div className="min-w-0 flex-1 space-y-2">
            <Skeleton className={index % 2 ? "h-4 w-36" : "h-4 w-48"} />
            <Skeleton className={index % 2 ? "h-3 w-3/5" : "h-3 w-4/5"} />
          </div>
          <Skeleton className="h-4 w-20 shrink-0" />
        </div>
      ))}
    </Card>
  );
}

/** "3 agents." or "2 of 5 agents match." under the list. */
export function ListCount({
  shown,
  total,
  singular,
  plural,
  note,
  verb = "match",
}: {
  shown: number;
  total: number;
  singular: string;
  plural: string;
  note?: string;
  /** "match" for a filtered list, "shown" when the list is paged. */
  verb?: "match" | "shown";
}) {
  return (
    <p className="tabular text-[13px] text-muted-foreground">
      {shown === total
        ? `${shown} ${shown === 1 ? singular : plural}.`
        : `${shown} of ${total} ${plural} ${verb}.`}
      {note ? ` ${note}` : ""}
    </p>
  );
}

/** Toggle one id in a selection set. */
export function toggleId(current: Set<string>, id: string, checked: boolean): Set<string> {
  const next = new Set(current);
  if (checked) next.add(id);
  else next.delete(id);
  return next;
}

/** Add or remove every shown id. */
export function toggleShown(current: Set<string>, shownIds: string[], checked: boolean): Set<string> {
  return checked
    ? new Set([...current, ...shownIds])
    : new Set([...current].filter((id) => !shownIds.includes(id)));
}
