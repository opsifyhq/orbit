/**
 * Guided setup for an agent (#950 U3): the starting points it offers, the name it gives a
 * draft and the plain sentences that say what an agent can do. A starting point is built
 * from agent fields that already exist (instructions, autonomy level, triggers, connector
 * bindings); nothing here is stored as its own field.
 *
 * Kept free of React and of the `@/` alias so plain `node --test` tests can import it.
 */

import { refusedCapabilities } from "./connection-usage-meta.ts";

export type GuidedAnswers = {
  purpose: string;
  audience: string;
  inputs: string;
  outputs: string;
  constraints: string;
  forbidden: string;
  failure: string;
  escalation: string;
  format: string;
  examples: string;
};

export const BLANK_ANSWERS: GuidedAnswers = {
  purpose: "",
  audience: "",
  inputs: "",
  outputs: "",
  constraints: "",
  forbidden: "",
  failure: "",
  escalation: "",
  format: "",
  examples: "",
};

export type StartingPointId = "assistant" | "triage" | "report" | "code";

export type StartingPoint = {
  id: StartingPointId;
  title: string;
  description: string;
  /** The draft's name while the description is still the one offered here. */
  name: string;
  /** Answers filled in for the person, who can change every one. */
  answers: Partial<GuidedAnswers>;
  /** "For example: ..." text under the questions left open. */
  examples: Partial<GuidedAnswers>;
  autonomyLevel: 1 | 2 | 3 | 4;
  /** A schedule trigger added to the draft. */
  schedule?: { cron: string; task: string };
  /**
   * Whether a connection is offered, and which connectors fit. "code_host" is GitHub or
   * GitLab; "any" is every connector an agent can read from.
   */
  connection?: { from: "code_host" | "any"; grants: "read" | "code"; why: string };
};

export const CODE_HOST_CONNECTORS: readonly string[] = ["github", "gitlab"];

export const STARTING_POINTS: readonly StartingPoint[] = [
  {
    id: "assistant",
    title: "Read-only assistant",
    description: "Answers questions and summarizes what it is given. It never changes anything.",
    name: "Read-only assistant",
    answers: {
      purpose: "Answer questions and summarize the material it is given. It reads and reports, and never changes anything.",
      outputs: "A short, direct answer that says what it is based on.",
      constraints: "Only read. Never change anything.\nSay so when the answer is not in the material.",
      forbidden: "Guess facts or make up sources.",
      failure: "Say what is missing and stop.",
      format: "Short Markdown. The answer first, details after.",
    },
    examples: {
      audience: "Colleagues who need a quick answer about our handbook",
      inputs: "The question, and any text or files given with the task.",
      escalation: "When the question is about a decision only a person can take.",
      examples: "Friendly and factual. No filler.",
    },
    autonomyLevel: 1,
  },
  {
    id: "triage",
    title: "Issue triage",
    description: "Reads new issues, sorts them by kind and urgency, and proposes a label and an owner.",
    name: "Issue triage",
    answers: {
      purpose: "Read the new issues, sort them by kind and urgency, and propose a label and an owner for each one.",
      outputs: "One line per issue: what it is about, how urgent it is, and the label and owner it proposes.",
      constraints: "Propose only. Never change an issue.\nGive the reason for every urgency it assigns.",
      forbidden: "Close, relabel or reassign an issue.",
      failure: "List the issues it could not read and continue with the rest.",
      format: "A Markdown table, most urgent first.",
    },
    examples: {
      audience: "The person who plans the week's work",
      inputs: "The open issues without a label.",
      escalation: "When an issue looks like a security problem or an outage.",
      examples: "Short and neutral. No blame.",
    },
    autonomyLevel: 2,
    connection: {
      from: "code_host",
      grants: "read",
      why: "It reads issues through a GitHub or GitLab connection.",
    },
  },
  {
    id: "report",
    title: "Scheduled report",
    description: "Writes a short report every working day about what changed and what needs attention.",
    name: "Daily report",
    answers: {
      purpose: "Write a short report every working day about what changed since the last one and what needs attention.",
      outputs: "Three short parts: what changed, what needs attention, and what is planned next.",
      constraints: "Only read. Never change anything.\nLeave out anything that did not change.",
      forbidden: "Invent activity when there was none.",
      failure: "Say which source it could not read and report on the rest.",
      format: "Short Markdown with a heading per part.",
    },
    examples: {
      audience: "The team, at the start of the day",
      inputs: "Yesterday's activity in the services it is connected to.",
      escalation: "When something has been waiting for a person for more than two days.",
      examples: "Plain and brief. One line per item.",
    },
    autonomyLevel: 1,
    schedule: { cron: "0 9 * * 1-5", task: "Write today's report." },
    connection: {
      from: "any",
      grants: "read",
      why: "It reads what changed through a connection. Without one it reports only on what the task gives it.",
    },
  },
  {
    id: "code",
    title: "Issue to pull request",
    description: "Takes one issue, makes the change in the repository and opens a pull request for review.",
    name: "Issue to pull request",
    answers: {
      purpose: "Take one issue, make the change in the repository, test it and open a pull request for review.",
      outputs: "A pull request that names the issue, says what changed and how it was tested.",
      constraints:
        "Work on a new branch. Never push to the main branch.\nKeep the change as small as the issue allows.\nAsk for the commit, the push and the pull request as one review when you can.",
      forbidden: "Merge a pull request or change files the issue does not concern.",
      failure: "Stop, leave the branch as it is and say what failed.",
      format: "A short Markdown summary with a link to the pull request.",
    },
    examples: {
      audience: "The reviewer of the pull request",
      inputs: "The issue number and the repository.",
      escalation: "When the issue is unclear or the tests fail for a reason outside the change.",
      examples: "Commit messages in the style of the repository.",
    },
    autonomyLevel: 3,
    connection: {
      from: "code_host",
      grants: "code",
      why: "It needs a GitHub or GitLab connection to read the issue, push a branch and open the pull request.",
    },
  },
];

/** "For example: ..." text when no starting point was chosen. Not about any one product. */
export const GENERAL_EXAMPLES: GuidedAnswers = {
  purpose: "Read the support requests that came in today and write a summary of the three most common problems.",
  audience: "The support lead",
  inputs: "The task, and the requests it can read through its connections.",
  outputs: "A short list of problems, each with how often it came up and one example.",
  constraints: "Only read. Never reply to a customer.",
  forbidden: "Share personal details of a customer.",
  failure: "Stop, say what failed and what is missing. Do not guess.",
  escalation: "When a request mentions a legal or safety problem.",
  format: "Short Markdown with a heading per problem.",
  examples: "Brief and factual.",
};

export function startingPoint(id: string | null | undefined): StartingPoint | null {
  return STARTING_POINTS.find((point) => point.id === id) ?? null;
}

/** The example shown under a question: the starting point's own, else the general one. */
export function exampleFor(point: StartingPoint | null, field: keyof GuidedAnswers): string {
  return point?.examples[field] ?? point?.answers[field] ?? GENERAL_EXAMPLES[field];
}

/**
 * The answers after choosing another starting point. A field the person wrote is kept;
 * one that is empty, or still holds what the previous starting point filled in, is replaced.
 */
export function switchStartingPoint(
  current: GuidedAnswers,
  from: StartingPoint | null,
  to: StartingPoint | null,
): GuidedAnswers {
  const next = { ...current };
  for (const field of Object.keys(BLANK_ANSWERS) as Array<keyof GuidedAnswers>) {
    const untouched = !current[field].trim() || current[field] === (from?.answers[field] ?? "");
    if (untouched) next[field] = to?.answers[field] ?? "";
  }
  return next;
}

/**
 * True when the person typed an answer of their own: a field that is neither empty nor
 * what the starting point filled in. Guided setup asks before these are dropped.
 */
export function answersTyped(answers: GuidedAnswers, point: StartingPoint | null): boolean {
  return (Object.keys(BLANK_ANSWERS) as Array<keyof GuidedAnswers>).some((field) => {
    const value = answers[field].trim();
    return value !== "" && value !== (point?.answers[field] ?? "").trim();
  });
}

const WEEKDAYS = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];

/** "at 8", "at 7:30", "at 5 pm" right after or before the words that say how often. */
const AT_TIME = String.raw`(?:\s*,?\s+at\s+(\d{1,2})(?::(\d{2}))?\s*(am|pm)?(?![\d:]))?`;
const HOW_OFTEN = new RegExp(
  String.raw`\b(?:(?:every|each)\s+(weekday morning|workday morning|working day|weekday|workday|work day|morning|afternoon|evening|night|day|hour|week|month|${WEEKDAYS.join("|")})(?:\s+(?:morning|afternoon|evening))?|(daily|nightly|hourly|weekly|monthly))\b${AT_TIME}`,
  "gi",
);

export type SuggestedSchedule = { cron: string; words: string };

/**
 * The schedule a description asks for in its own words: "every morning", "each Monday at
 * 8". Only an offer: the person sees it and can leave it out. `null` when it names none.
 */
export function suggestedSchedule(description: string): SuggestedSchedule | null {
  const flat = description.replace(/\s+/g, " ").trim();
  // "daily" says how often at the end of a phrase; in "the weekly sales numbers" it says
  // which numbers.
  const match = [...flat.matchAll(HOW_OFTEN)].find(
    (found) => !found[2] || Boolean(found[3]) || /^\s*([.,;:!?]|$)/.test(flat.slice(found.index + found[0].length)),
  );
  if (!match) return null;
  const words = match[0].trim();
  const often = (match[1] ?? match[2]).toLowerCase();
  if (often === "hour" || often === "hourly") return { cron: "0 * * * *", words };

  let hour = /evening/i.test(words) ? 18 : /afternoon/i.test(words) ? 14 : /night/i.test(words) ? 22 : 9;
  let minute = 0;
  if (match[3]) {
    const half = match[5]?.toLowerCase();
    const given = Number(match[3]);
    const read = half === "pm" && given < 12 ? given + 12 : half === "am" && given === 12 ? 0 : given;
    // "at 45" is not a time: keep the usual hour.
    if (read < 24 && Number(match[4] ?? 0) < 60) {
      hour = read;
      minute = Number(match[4] ?? 0);
    }
  }
  const at = `${minute} ${hour}`;
  const day = WEEKDAYS.indexOf(often);
  if (day >= 0) return { cron: `${at} * * ${day}`, words };
  if (often.startsWith("w") && often !== "week" && often !== "weekly") return { cron: `${at} * * 1-5`, words };
  if (often === "week" || often === "weekly") return { cron: `${at} * * 1`, words };
  if (often === "month" || often === "monthly") return { cron: `${at} 1 * *`, words };
  return { cron: `${at} * * *`, words };
}

/** The description without the words that say how often: they are the schedule, not the job. */
function withoutSchedule(description: string): string {
  const often = suggestedSchedule(description);
  if (!often) return description;
  const flat = description.replace(/\s+/g, " ").trim();
  const at = flat.indexOf(often.words);
  const before = flat.slice(0, at).replace(/[\s,]+$/, "");
  const after = flat.slice(at + often.words.length).replace(/^[\s,]+/, "");
  return [before, after].filter(Boolean).join(" ").replace(/\s+([.!?;:])/g, "$1");
}

const LEAD_INS = [
  /^(please|kindly)\s+/i,
  /^(i|we)\s+(want|need|would like|wish)\s+(to have\s+|to\s+)?/i,
  /^(i|we)['’]d like\s+(to have\s+|to\s+)?/i,
  /^(create|make|build|set up|give me)\s+(an?|the)\s+(agent|assistant|helper|bot)\s+(that|which|who|to)\s+/i,
  /^(an?|the|this)\s+(agent|assistant|helper|bot)\s+(that|which|who|to)\s+/i,
  /^(it|this agent|the agent)\s+(should|must|will|can|has to|needs to)\s+/i,
  /^to\s+/i,
];

const CLAUSE_BREAK = /,\s|\s(?:and|so that|so|when|then|but|because|while)\s/i;

/**
 * A name for a draft, taken from what the person described: the first thing the
 * description says the agent does. "Watch the queue for stuck jobs and report them."
 * becomes "Watch the queue for stuck jobs".
 */
export function deriveAgentName(description: string, max = 60): string {
  let text = withoutSchedule(description).replace(/\s+/g, " ").trim();
  text = text.split(/[.!?;:\n]/)[0]?.trim() ?? "";
  for (let pass = 0; pass < 3; pass += 1) {
    for (const pattern of LEAD_INS) text = text.replace(pattern, "");
  }
  const cut = text.search(CLAUSE_BREAK);
  if (cut > 0 && text.slice(0, cut).trim().split(" ").length >= 2) text = text.slice(0, cut);
  const words = text.trim().split(" ").filter(Boolean).slice(0, 7);
  while (words.length > 1 && words.join(" ").length > max) words.pop();
  const name = words.join(" ").slice(0, max).replace(/[\s,\-–—]+$/, "");
  if (!name) return "New agent";
  return name.charAt(0).toUpperCase() + name.slice(1);
}

/** The name the drafting API gives when it had nothing better: its fixed fallback, or the audience answer. */
export function isGenericDraftName(name: string, audience: string): boolean {
  const clean = name.trim();
  if (!clean || clean === "Operations agent") return true;
  const who = audience.trim();
  return Boolean(who) && (clean === who || clean === who.slice(0, 80));
}

export type DraftBinding = { connector: string; connectionId: string; capabilities: string[] };

/**
 * What "Issue to pull request" may do besides reading: comment, commit, push a branch and
 * open the request, as three reviews or as one (`repo.deliver`, #672). Merging and approving
 * are left out on purpose: the platform, not the instructions, is what keeps the agent from
 * doing them.
 */
/** The combined request and the steps a connection must allow for it to work. */
const DELIVER_NEEDS = ["repo.deliver", "repo.commit", "repo.push", "pulls.create", "merge_requests.create"];

export const CODE_WORK_CAPABILITIES: readonly string[] = [
  "issues.comment",
  "repo.commit",
  "repo.push",
  "pulls.create",
  "merge_requests.create",
  "repo.deliver",
];

/**
 * The capabilities a starting point grants on a connector, taken from the connector's own
 * list: everything that only reads, plus for code work the short list above. The combined
 * request is left out when the connection's own list (`allowed`; empty means no limit) refuses
 * it or one of the steps it needs: every such request would be refused, and a first run would
 * open with a failed action.
 */
export function grantedCapabilities(
  grants: "read" | "code",
  capabilities: ReadonlyArray<{ id: string; effect: string }>,
  allowed: readonly string[] = [],
): string[] {
  const offered = capabilities.map((capability) => capability.id);
  const deliverRefused = refusedCapabilities(
    DELIVER_NEEDS.filter((id) => offered.includes(id)),
    allowed,
  ).length > 0;
  return capabilities
    .filter(
      (capability) =>
        capability.effect === "read" ||
        (grants === "code" &&
          CODE_WORK_CAPABILITIES.includes(capability.id) &&
          !(capability.id === "repo.deliver" && deliverRefused)),
    )
    .map((capability) => capability.id);
}

type Json = Record<string, unknown>;
const record = (value: unknown): Json => (value && typeof value === "object" ? (value as Json) : {});

/**
 * The drafted agent with what the description and the starting point add: a name taken
 * from the description, and the starting point's autonomy level, schedule and connection.
 * Only fields the agent definition already has are set.
 */
export function finishAgentDraft(
  rendered: Json,
  options: {
    answers: Pick<GuidedAnswers, "purpose" | "audience">;
    point: StartingPoint | null;
    timezone?: string;
    binding?: DraftBinding | null;
    /** The schedule the description asked for, when the person kept it. */
    schedule?: SuggestedSchedule | null;
  },
): Json {
  const next = structuredClone(rendered);
  const metadata = record(next.metadata);
  const spec = record(next.spec);
  const instructions = record(spec.instructions);
  const { answers, point } = options;

  const given = String(metadata.name ?? "");
  if (isGenericDraftName(given, answers.audience)) {
    const name =
      point && answers.purpose.trim() === point.answers.purpose ? point.name : deriveAgentName(answers.purpose);
    metadata.name = name;
    // The drafted text opens with the same generic name as a heading.
    const system = String(instructions.system ?? "");
    const heading = `# ${given}\n`;
    if (given && system.startsWith(heading)) {
      const who = answers.audience.trim();
      instructions.system = `# ${name}\n${who ? `\n## Who it helps\n${who}\n` : ""}${system.slice(heading.length)}`;
    }
  }

  if (point) {
    spec.autonomy = { ...record(spec.autonomy), level: point.autonomyLevel };
    spec.triggers = point.schedule
      ? [
          {
            type: "schedule",
            cron: point.schedule.cron,
            ...(options.timezone ? { timezone: options.timezone } : {}),
            task: point.schedule.task,
          },
        ]
      : [];
    spec.connectors = options.binding ? [options.binding] : [];
  }
  if (options.schedule && !point?.schedule) {
    spec.triggers = [
      {
        type: "schedule",
        cron: options.schedule.cron,
        ...(options.timezone ? { timezone: options.timezone } : {}),
        task: answers.purpose.trim(),
      },
    ];
  }

  spec.instructions = instructions;
  next.metadata = metadata;
  next.spec = spec;
  return next;
}

type SpecLike = {
  autonomy?: { level?: number; approvalMode?: string };
  connectors?: ReadonlyArray<{ connector: string }>;
  triggers?: ReadonlyArray<{ type: string }>;
};

function listWords(items: string[]): string {
  if (items.length <= 1) return items[0] ?? "";
  return `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

/**
 * What an agent can do now, in sentences a newcomer can read: how far it may go, what it
 * reaches and when it runs. Shown on the draft review and after creation.
 */
export function describeAgent(
  spec: SpecLike,
  options: { connectorName?: (slug: string) => string; scheduleText?: string } = {},
): string[] {
  const level = spec.autonomy?.level ?? 2;
  const lines: string[] = [];
  if (level <= 1) lines.push("It can read and report. It cannot change anything.");
  else if (level === 2) lines.push("It can read and propose actions. It cannot change anything.");
  // "writes" is an older name for "always": the platform asks before every write for both.
  else if (level === 3 || spec.autonomy?.approvalMode === "always" || spec.autonomy?.approvalMode === "writes")
    lines.push("It can prepare changes. A person approves each one before it happens.");
  else lines.push("It can act by itself, within what its connections allow.");

  const connectors = [...new Set((spec.connectors ?? []).map((binding) => binding.connector))];
  if (connectors.length === 0) {
    lines.push("It has no connection, so it works only with what the task gives it.");
  } else {
    const names = connectors.map((slug) => options.connectorName?.(slug) ?? slug);
    lines.push(`It reaches ${listWords(names)} through ${connectors.length === 1 ? "its connection" : "its connections"}.`);
  }

  const schedules = (spec.triggers ?? []).filter((trigger) => trigger.type === "schedule").length;
  if (schedules === 0) lines.push("It runs when someone starts it.");
  else if (schedules === 1 && options.scheduleText)
    lines.push(`It also runs on a schedule (${options.scheduleText}) once it is active.`);
  else lines.push("It also runs on a schedule once it is active.");
  return lines;
}
