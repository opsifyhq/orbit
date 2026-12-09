/**
 * "1 agent", "3 agents"; pass `many` for irregular plurals ("1 policy", "2 policies").
 * Kept free of imports so modules tested with `node --test` can use it.
 */
export function plural(count: number, one: string, many = `${one}s`): string {
  return `${count} ${count === 1 ? one : many}`;
}
