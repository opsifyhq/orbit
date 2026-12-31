/** Older API replicas ignore the recent cursor and return the first ascending
 * page repeatedly. Refuse out-of-order results instead of mislabelling history. */
function incompatible(): never {
  throw new Error("The incident order could not be verified. Check that all API replicas are up to date and try again.");
}

type Update = { id: string; recordedAt: string };

export function recentIncidents<T extends Update>(rows: T[], cursor?: { beforeTime: string; beforeId: string }): T[] {
  let previous = cursor && { recordedAt: cursor.beforeTime, id: cursor.beforeId };
  for (const row of rows) {
    // The API emits UTC timestamps with variable fractional precision. Preserve
    // microseconds rather than truncating to JavaScript's millisecond precision.
    if (previous) {
      const currentTime = row.recordedAt.slice(0, -1);
      const previousTime = previous.recordedAt.slice(0, -1);
      if (currentTime > previousTime || (currentTime === previousTime && row.id >= previous.id)) incompatible();
    }
    previous = row;
  }
  return rows;
}

export function recentTransitions<T extends { version: number }>(rows: T[], before?: number): T[] {
  for (const row of rows) {
    if (before !== undefined && row.version >= before) incompatible();
    before = row.version;
  }
  return rows;
}
