/**
 * Who manages the model of a new agent, before the person chose anything (#950 U3). The
 * answer follows the harness its runs would use: a harness that signs in with its own
 * account manages the model itself; one without an account needs an ORBIT provider.
 * Choosing a provider from the list always wins, and a saved agent keeps what it has.
 *
 * Kept free of React and of the `@/` alias so plain `node --test` tests can import it.
 */

/** `ProviderNeed` from `worker-readiness.ts`, as a plain string so this file imports nothing. */
type Need = "none" | "harness_only" | "optional" | "required" | "unknown";

export function defaultModelManagement(need: Need, orbitProviders: number): "harness" | "platform" {
  // Without a provider to choose, "platform" could not be saved: stay with the harness.
  return need === "required" && orbitProviders > 0 ? "platform" : "harness";
}

/** The Advanced line that says what is set, without the word "platform". */
export function modelManagementSummary(management: string): string {
  return management === "platform" ? "ORBIT manages the model" : "The harness manages the model";
}
