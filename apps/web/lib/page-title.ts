/**
 * The page part of the document title. Create and edit pages get their own title
 * ("New agent", "Edit skill") so browser tabs and history can tell them apart from the
 * list they belong to; other pages use their section's label.
 */
const NOUNS: Record<string, string> = {
  agents: "agent",
  "agent-teams": "agent team",
  skills: "skill",
  connections: "connection",
  models: "model provider",
  outputs: "notification",
  environments: "variable set",
};

/**
 * An editing screen with a name of its own is called by it, the same as its page header
 * and the handbook. "New agent" stays: that page offers Guided setup before Agent Studio.
 */
const EDITORS: Record<string, string> = {
  agents: "Agent Studio",
  "agent-teams": "Team Studio",
};

export function pageTitle(pathname: string, sectionLabel: string): string {
  const parts = pathname.split("/").filter(Boolean);
  const noun = NOUNS[parts[0] ?? ""];
  if (noun && parts.length === 2 && parts[1] === "new") return `New ${noun}`;
  if (noun && parts.length === 3 && parts[2] === "edit") return EDITORS[parts[0]] ?? `Edit ${noun}`;
  return sectionLabel;
}

/**
 * The full document title for a page about one object ("Nightly triage · Agents · ORBIT"),
 * so two detail tabs can be told apart. Falls back to the section title while the name is
 * not known yet.
 */
export function resourcePageTitle(name: string | null | undefined, sectionLabel: string): string {
  const clean = name?.trim();
  return clean ? `${clean} · ${sectionLabel} · ORBIT` : `${sectionLabel} · ORBIT`;
}
