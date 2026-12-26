/**
 * Tool policy rules as the Settings screen shows and saves them (#19). A rule decides one
 * thing about a tool call: ask a person, refuse, or allow. Kept free of React and of the
 * `@/` alias so plain `node --test` tests can import it.
 */

export type ToolRuleAction = "require_approval" | "deny" | "allow";

export const TOOL_RULE_ACTIONS: ReadonlyArray<{ value: ToolRuleAction; label: string; hint: string }> = [
  { value: "require_approval", label: "Ask for approval", hint: "The call waits until a person approves it." },
  { value: "deny", label: "Refuse", hint: "The call is refused. The agent is told why." },
  {
    value: "allow",
    label: "Allow",
    hint: "The call needs no rule-based approval. It never lifts an approval or a refusal that the autonomy level requires.",
  },
];

export function toolRuleActionLabel(action: string): string {
  return TOOL_RULE_ACTIONS.find((item) => item.value === action)?.label ?? action;
}

const EFFECT_WORDS: Record<string, string> = {
  read: "only reads",
  write: "changes something",
  external_side_effect: "publishes or sends something",
};

type Matcher = {
  tool?: string | null;
  commandRegex?: string | null;
  pathGlob?: string | null;
  effect?: string | null;
  capability?: string | null;
  connection?: string | null;
};

/** What a rule matches, in one line. A rule without conditions matches every call. */
export function toolRuleInWords(matcher: Matcher | null | undefined): string {
  const parts = [
    matcher?.tool ? `tool ${matcher.tool}` : null,
    matcher?.commandRegex ? `command matches ${matcher.commandRegex}` : null,
    matcher?.pathGlob ? `path ${matcher.pathGlob}` : null,
    matcher?.effect ? (EFFECT_WORDS[matcher.effect] ?? matcher.effect) : null,
    matcher?.capability ? `capability ${matcher.capability}` : null,
    matcher?.connection ? `connection ${matcher.connection}` : null,
  ].filter(Boolean);
  return parts.length ? parts.join(" · ") : "Every tool call";
}

export type ToolRuleForm = {
  name: string;
  action: ToolRuleAction;
  tool: string;
  commandRegex: string;
  pathGlob: string;
  effect: string;
  capability: string;
  connection: string;
  reason: string;
};

export const EMPTY_TOOL_RULE: ToolRuleForm = {
  name: "",
  action: "require_approval",
  tool: "",
  commandRegex: "",
  pathGlob: "",
  effect: "",
  capability: "",
  connection: "",
  reason: "",
};

/** The request body for a new rule: only the conditions that were filled in. */
export function toolRuleBody(form: ToolRuleForm) {
  const matcher: Record<string, string> = {};
  for (const key of ["tool", "commandRegex", "pathGlob", "effect", "capability", "connection"] as const) {
    const value = form[key].trim();
    if (value) matcher[key] = value;
  }
  const reason = form.reason.trim();
  return { name: form.name.trim(), action: form.action, matcher, ...(reason ? { reason } : {}) };
}

/**
 * What to tell the person before saving, or null. A command or path condition without a
 * tool also matches calls that carry no command or path, and a rule without any condition
 * matches every call: both are allowed, and both surprise people.
 */
export function toolRuleWarning(form: ToolRuleForm): string | null {
  if (form.action === "allow") return null;
  const { matcher } = toolRuleBody(form);
  const does = form.action === "deny" ? "refuses" : "asks for approval before";
  if (Object.keys(matcher).length === 0) return `Without a condition this rule ${does} every tool call.`;
  if ((matcher.commandRegex || matcher.pathGlob) && !matcher.tool) {
    return `Without a tool name this rule also ${does} calls that carry no ${matcher.commandRegex ? "command" : "path"}. Add a tool, for example bash.`;
  }
  return null;
}
