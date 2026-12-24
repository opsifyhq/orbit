import { ApiError } from "./api-error.ts";

/**
 * The dependants named by a 409 "still used by" refusal (`details` with path `usedBy`), or an
 * empty list for any other error.
 */
export function usedByFromError(error: unknown): string[] {
  if (!(error instanceof ApiError) || error.status !== 409) return [];
  return (error.details ?? []).filter((detail) => detail.path === "usedBy").map((detail) => detail.message);
}

/** One sentence naming what still uses an item, for a toast after a refused delete. */
export function stillUsedMessage(noun: string, usedBy: string[]): string {
  return `This ${noun} is still used by ${usedBy.join(", ")}. Remove it there first.`;
}

/**
 * What the question before a delete says about use, when the page knows of no user. It promises
 * nothing: the API refuses the delete for anything that uses the item, also what is hidden here.
 */
export function deleteQuestion(noun: string, usageKnown: boolean): string {
  const seen = usageKnown ? `Nothing you can see uses this ${noun}.` : `ORBIT could not check what uses this ${noun}.`;
  return `${seen} If something still does, it is not deleted. Deleting cannot be undone.`;
}

/** The message for a failed delete: the dependants when the API listed them, else `fallback`. */
export function deleteFailureMessage(noun: string, error: unknown, fallback: string): string {
  const usedBy = usedByFromError(error);
  return usedBy.length ? stillUsedMessage(noun, usedBy) : fallback;
}
