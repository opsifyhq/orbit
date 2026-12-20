"use client";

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
