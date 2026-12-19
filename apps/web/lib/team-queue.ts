/**
 * What adding items to a team's queue did, in words. The API returns every item it was
 * sent, with `created: false` for one whose key was already queued (it is left as it was).
 * Kept free of React so plain `node --test` tests can import it.
 */
export function enqueueSummary(results: ReadonlyArray<{ created: boolean }>): string {
  const created = results.filter((result) => result.created).length;
  const existing = results.length - created;
  if (!existing) return created === 1 ? "Item added" : `${created} items added`;
  if (!created) {
    return existing === 1
      ? "Nothing added: the item was already queued"
      : `Nothing added: all ${existing} items were already queued`;
  }
  return `${created === 1 ? "1 item" : `${created} items`} added; ${
    existing === 1 ? "1 was" : `${existing} were`
  } already queued`;
}
