/**
 * Reading a whole list from an API that returns at most 500 items per request.
 * Kept free of React and the API client so plain `node --test` tests can import it.
 */

/** The most items one request returns. */
export const LIST_PAGE = 500;

export interface ListPage<T> {
  items: T[];
  nextCursor?: string | null;
  total: number;
}

/**
 * The items of a list, page after page up to `pages` (5,000 items by default), so a very
 * large list cannot stall the screen. `nextCursor` stays set when there are more.
 */
export async function fetchAllPages<T>(
  fetchPage: (cursor?: string) => Promise<ListPage<T>>,
  pages = 10,
): Promise<ListPage<T>> {
  const items: T[] = [];
  let cursor: string | undefined;
  let total = 0;
  for (let page = 0; page < pages; page += 1) {
    const result = await fetchPage(cursor);
    items.push(...result.items);
    total = result.total;
    cursor = result.nextCursor ?? undefined;
    if (!cursor || result.items.length === 0 || items.length >= total) break;
  }
  return { items, total, nextCursor: cursor ?? null };
}

/** `path` with the query for one page of its list. */
export function listPagePath(path: string, cursor?: string): string {
  return `${path}?limit=${LIST_PAGE}${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`;
}
