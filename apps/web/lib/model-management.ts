/**
 * Whether a harness can run a model that ORBIT manages (`model.management: platform`).
 * The API refuses such a run on a harness whose descriptor says
 * `supportsPlatformProviders: false` (Claude Code signs in with its own account), so the
 * agent editor branches on the same flag, never on a harness name. Kept free of React so
 * plain `node --test` tests can import it.
 */

type HarnessLike = {
  kind: string;
  descriptor?: { capabilities?: { supportsPlatformProviders?: boolean } } | null;
};

/** False only when the harness is known and its descriptor says it cannot; unknown is allowed. */
export function takesPlatformModels(
  harness: string | null | undefined,
  harnesses: readonly HarnessLike[] | undefined,
): boolean {
  if (!harness) return true;
  const found = harnesses?.find((item) => item.kind === harness);
  return found?.descriptor?.capabilities?.supportsPlatformProviders !== false;
}
