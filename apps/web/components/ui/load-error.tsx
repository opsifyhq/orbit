"use client";

import type { ReactNode } from "react";
import { errorMessage } from "@orbit/api-client";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";

/**
 * A list or section that did not load: what failed, why, and one way to try again.
 * Every list page uses this, so the retry is always in the same place.
 */
export function LoadError({
  title,
  query,
}: {
  /** "Agents could not be loaded". */
  title: string;
  query: { error: unknown; isFetching: boolean; refetch: () => unknown };
}) {
  return (
    <Callout
      tone="danger"
      title={title}
      action={
        <Button size="sm" variant="outline" onClick={() => void query.refetch()} loading={query.isFetching}>
          Try again
        </Button>
      }
    >
      {errorMessage(query.error)}
    </Callout>
  );
}

/**
 * Above a list that is on screen but could not be read again: the rows stay, and this says
 * they may be old. Pair it with `LoadError` for `query.isLoadingError`.
 */
export function StaleNotice({
  what,
  query,
}: {
  /** "This list", "The queue". */
  what: string;
  query: { error: unknown; isRefetchError: boolean; isFetching: boolean; refetch: () => unknown };
}) {
  if (!query.isRefetchError) return null;
  return (
    <Callout
      tone="warning"
      title={`${what} may be out of date`}
      action={
        <Button size="sm" variant="outline" onClick={() => void query.refetch()} loading={query.isFetching}>
          Try again
        </Button>
      }
    >
      ORBIT could not refresh it: {errorMessage(query.error)}
    </Callout>
  );
}

/** A picker's choices: while they load, or when they did not, it says so instead of "none yet". */
export function LoadedChoices({
  what,
  query,
  children,
}: {
  /** "agents", "variable sets". */
  what: string;
  query: { error: unknown; isLoading: boolean; isLoadingError: boolean; isFetching: boolean; refetch: () => unknown };
  children: ReactNode;
}) {
  if (query.isLoadingError) {
    return <LoadError title={`${what[0].toUpperCase()}${what.slice(1)} could not be loaded`} query={query} />;
  }
  if (query.isLoading) return <p className="text-[13px] text-muted-foreground">Loading {what}…</p>;
  return children;
}
