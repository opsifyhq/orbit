import type { components } from "@orbit/api-client";

export type DemoData = components["schemas"]["DemoData"];
export type DemoRemoval = components["schemas"]["DemoRemoval"];

export const demoDataQueryKey = ["settings", "demo"] as const;

function count(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** What the confirmation names: "2 demo agents, their runs and approvals, and 1 demo connection". */
export function demoContents(data: Pick<DemoData, "agents" | "connections">): string {
  const parts: string[] = [];
  if (data.agents.length > 0) {
    parts.push(`${count(data.agents.length, "demo agent", "demo agents")}, their runs and approvals`);
  }
  if (data.connections.length > 0) {
    parts.push(count(data.connections.length, "demo connection", "demo connections"));
  }
  return parts.join(", and ");
}

/** One sentence about a finished removal, including what had to stay. */
export function removalSentence(removal: DemoRemoval): string {
  const removed = demoContents({
    agents: removal.removedAgents,
    connections: removal.removedConnections,
  });
  const kept = removal.keptConnections.map((connection) => connection.name);
  const first = removed ? `Removed ${removed}.` : "There was no demo data to remove.";
  if (kept.length === 0) return first;
  return `${first} Kept ${kept.join(", ")}: an agent of yours uses it. Remove it under Connections when nothing uses it.`;
}
