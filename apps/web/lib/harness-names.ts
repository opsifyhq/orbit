/**
 * Product names of the harnesses, keyed by slug. The one source for harness labels in the
 * web app. Kept free of imports so modules tested with `node --test` can use it.
 */
export const HARNESS_NAMES: Readonly<Record<string, string>> = {
  mock: "Mock",
  opencode: "OpenCode",
  pi: "Pi",
  claude_code: "Claude Code",
};
