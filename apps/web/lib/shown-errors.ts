/** An error raised this shortly before a page change was raised by the step that made it. */
export const JUST_SHOWN_MS = 1500;

type Id = string | number;

/** Which errors are on screen and since when. Kept apart from the toasts so it can be tested. */
export function createShownErrors(now: () => number = Date.now) {
  const shown = new Map<Id, number>();
  function take(which: (at: number) => boolean): Id[] {
    const taken = [...shown].filter(([, at]) => which(at)).map(([id]) => id);
    for (const id of taken) shown.delete(id);
    return taken;
  }
  return {
    add: (id: Id) => void shown.set(id, now()),
    has: (id: Id) => shown.has(id),
    takeAll: () => take(() => true),
    takeOlder: () => take((at) => now() - at > JUST_SHOWN_MS),
  };
}
