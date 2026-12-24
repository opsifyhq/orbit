/**
 * Which agents or teams Start work shows (#966). Kept free of imports so plain `node --test`
 * tests can load it.
 */
export interface WhoOption {
  id: string;
  name: string;
  detail: string;
  /** What it is for, in its owner's words. */
  about?: string;
  /** This person may see it but not run it: shown last, and not to be chosen. */
  locked?: boolean;
}

/** With more than this, there is a search field and the rest is folded. */
export const WHO_LIMIT = 6;

/** The options to show, and how many are folded. The chosen one is always in view. */
export function shownWho<T extends WhoOption>(
  options: readonly T[],
  state: { search: string; chosen: string; all: boolean },
): { shown: T[]; folded: number; matches: number } {
  const term = state.search.trim().toLowerCase();
  const matching = options
    .filter((option) => !term || `${option.name} ${option.about ?? ""} ${option.detail}`.toLowerCase().includes(term))
    .sort((a, b) => Number(a.locked ?? false) - Number(b.locked ?? false));
  const shown = state.all ? matching : matching.slice(0, WHO_LIMIT);
  const folded = matching.length - shown.length;
  const chosen = options.find((option) => option.id === state.chosen);
  if (!chosen || shown.includes(chosen)) return { shown, folded, matches: matching.length };
  return { shown: [chosen, ...shown], folded: matching.includes(chosen) ? folded - 1 : folded, matches: matching.length };
}
