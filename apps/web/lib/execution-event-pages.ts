/**
 * The events endpoint returns at most one page of events per request, oldest first, after
 * `afterSeq`. A run with more events than one page needs several requests, or the end of
 * its history is missing: the live stream only fills that gap while the run is still going.
 * Kept free of React and the API client so plain `node --test` tests can import it.
 */

/** The API's shared page limit; asking for more returns 400. */
export const EXECUTION_EVENTS_PAGE_LIMIT = 500;

/** Requests before giving up (50,000 events at the default limit); the stream reads the rest. */
export const EXECUTION_EVENTS_MAX_PAGES = 100;

export interface EventPages<T> {
  items: T[];
  /** False when reading stopped before the last event (page cap or a cursor that did not move). */
  complete: boolean;
}

/** Read every page of a run's events by following `afterSeq` until a page comes back short. */
export async function fetchEventPages<T extends { seq: number }>(
  fetchPage: (afterSeq: number, limit: number) => Promise<{ items: T[] }>,
  options: { limit?: number; maxPages?: number } = {},
): Promise<EventPages<T>> {
  const limit = options.limit ?? EXECUTION_EVENTS_PAGE_LIMIT;
  const maxPages = options.maxPages ?? EXECUTION_EVENTS_MAX_PAGES;
  const items: T[] = [];
  let afterSeq = 0;
  for (let page = 0; page < maxPages; page += 1) {
    const batch = (await fetchPage(afterSeq, limit)).items;
    items.push(...batch);
    if (batch.length < limit) return { items, complete: true };
    const last = batch[batch.length - 1].seq;
    // A cursor that does not advance would ask for the same page forever.
    if (!(last > afterSeq)) return { items, complete: false };
    afterSeq = last;
  }
  return { items, complete: false };
}
