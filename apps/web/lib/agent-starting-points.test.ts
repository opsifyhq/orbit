import assert from "node:assert/strict";
import { test } from "node:test";

import {
  BLANK_ANSWERS,
  GENERAL_EXAMPLES,
  STARTING_POINTS,
  answersTyped,
  deriveAgentName,
  describeAgent,
  exampleFor,
  finishAgentDraft,
  suggestedSchedule,
  grantedCapabilities,
  isGenericDraftName,
  startingPoint,
  switchStartingPoint,
} from "./agent-starting-points.ts";

const draft = (name = "Operations agent") => ({
  apiVersion: "orbit.io/v1",
  kind: "Agent",
  metadata: { name, description: "x", labels: {} },
  spec: {
    model: { management: "harness", params: {} },
    instructions: { system: `# ${name}\n\n## Goal\nx`, constraints: [] },
    connectors: [],
    triggers: [],
    autonomy: { level: 2, approvalMode: "auto" },
  },
});

test("general work comes first: three starting points, code work as one more", () => {
  assert.deepEqual(
    STARTING_POINTS.map((point) => point.id),
    ["assistant", "triage", "report", "code"],
  );
  for (const point of STARTING_POINTS) {
    assert.ok(point.answers.purpose, point.id);
    // No example is about one product, and none uses a dash as punctuation.
    const text = JSON.stringify(point);
    assert.doesNotMatch(text, /Kubernetes|—/, point.id);
  }
  assert.doesNotMatch(JSON.stringify(GENERAL_EXAMPLES), /Kubernetes|—/);
});

test("a name comes from what was described", () => {
  assert.equal(
    deriveAgentName("Watch the queue for stuck jobs and report them."),
    "Watch the queue for stuck jobs",
  );
  assert.equal(
    deriveAgentName("I want an agent that answers questions about our handbook."),
    "Answers questions about our handbook",
  );
  assert.equal(deriveAgentName("Please summarise the weekly sales numbers, then mail them"), "Summarise the weekly sales numbers");
  assert.equal(deriveAgentName("   "), "New agent");
  assert.ok(deriveAgentName("word ".repeat(40)).length <= 60);
});

test("the API's fallback name and an echoed audience are generic", () => {
  assert.equal(isGenericDraftName("Operations agent", ""), true);
  assert.equal(isGenericDraftName("Support lead", "Support lead"), true);
  assert.equal(isGenericDraftName("Ticket summariser", "Support lead"), false);
});

test("choosing another starting point keeps what the person wrote", () => {
  const triage = startingPoint("triage");
  const report = startingPoint("report");
  const first = switchStartingPoint(BLANK_ANSWERS, null, triage);
  assert.equal(first.purpose, triage?.answers.purpose);
  const edited = { ...first, outputs: "My own wording" };
  const second = switchStartingPoint(edited, triage, report);
  assert.equal(second.purpose, report?.answers.purpose);
  assert.equal(second.outputs, "My own wording");
  const cleared = switchStartingPoint(second, report, null);
  assert.equal(cleared.purpose, "");
  assert.equal(cleared.outputs, "My own wording");
});

test("examples match the starting point", () => {
  assert.equal(exampleFor(null, "audience"), GENERAL_EXAMPLES.audience);
  assert.equal(exampleFor(startingPoint("code"), "audience"), "The reviewer of the pull request");
});

test("a finished draft is named after the description and carries the starting point's settings", () => {
  const report = startingPoint("report")!;
  const named = finishAgentDraft(draft(), {
    answers: { purpose: report.answers.purpose!, audience: "" },
    point: report,
    timezone: "Europe/Amsterdam",
  }) as ReturnType<typeof draft> & { spec: { triggers: Array<Record<string, unknown>> } };
  assert.equal(named.metadata.name, "Daily report");
  assert.ok(named.spec.instructions.system.startsWith("# Daily report\n"));
  assert.equal(named.spec.autonomy.level, 1);
  assert.equal(named.spec.autonomy.approvalMode, "auto");
  assert.deepEqual(named.spec.triggers, [
    { type: "schedule", cron: "0 9 * * 1-5", timezone: "Europe/Amsterdam", task: "Write today's report." },
  ]);
  assert.deepEqual(named.spec.connectors, []);

  const own = finishAgentDraft(draft("Support lead"), {
    answers: { purpose: "Summarise today's support requests.", audience: "Support lead" },
    point: null,
  }) as ReturnType<typeof draft>;
  assert.equal(own.metadata.name, "Summarise today's support requests");
  assert.match(own.spec.instructions.system, /^# Summarise today's support requests\n\n## Who it helps\nSupport lead\n/);
  assert.equal(own.spec.autonomy.level, 2);

  // A name the model wrote is kept.
  const kept = finishAgentDraft(draft("Ticket summariser"), {
    answers: { purpose: "Summarise tickets.", audience: "Support lead" },
    point: null,
  }) as ReturnType<typeof draft>;
  assert.equal(kept.metadata.name, "Ticket summariser");
});

test("a connection is bound only when one was chosen, with capabilities from the connector", () => {
  const capabilities = [
    { id: "issues.list", effect: "read" },
    { id: "issues.update", effect: "write" },
    { id: "repo.push", effect: "external_side_effect" },
    { id: "merge_requests.create", effect: "external_side_effect" },
    { id: "merge_requests.merge", effect: "external_side_effect" },
    { id: "merge_requests.approve", effect: "external_side_effect" },
  ];
  assert.deepEqual(grantedCapabilities("read", capabilities), ["issues.list"]);
  // Code work may push and open the request. Merging and approving are never granted.
  assert.deepEqual(grantedCapabilities("code", capabilities), ["issues.list", "repo.push", "merge_requests.create"]);
  // The combined request comes with code work, unless the connection's own list refuses it or
  // a step it needs. A connection without a list has no limit. Reading never gets it.
  const withDeliver = [...capabilities, { id: "repo.deliver", effect: "external_side_effect" }];
  const all = ["issues.list", "repo.push", "merge_requests.create", "repo.deliver"];
  assert.deepEqual(grantedCapabilities("code", withDeliver), all);
  assert.deepEqual(grantedCapabilities("code", withDeliver, []), all);
  assert.deepEqual(grantedCapabilities("code", withDeliver, ["repo.deliver", "repo.push", "merge_requests.create"]), all);
  assert.equal(grantedCapabilities("code", withDeliver, ["repo.deliver"]).includes("repo.deliver"), false);
  assert.equal(grantedCapabilities("code", withDeliver, ["repo.push"]).includes("repo.deliver"), false);
  assert.deepEqual(grantedCapabilities("read", withDeliver), ["issues.list"]);
  const bound = finishAgentDraft(draft(), {
    answers: { purpose: "x", audience: "" },
    point: startingPoint("triage"),
    binding: { connector: "github", connectionId: "c1", capabilities: ["issues.list"] },
  }) as { spec: { connectors: unknown[] } };
  assert.deepEqual(bound.spec.connectors, [
    { connector: "github", connectionId: "c1", capabilities: ["issues.list"] },
  ]);
});

test("what an agent can do is said in plain sentences", () => {
  assert.deepEqual(describeAgent({ autonomy: { level: 1 }, connectors: [], triggers: [] }), [
    "It can read and report. It cannot change anything.",
    "It has no connection, so it works only with what the task gives it.",
    "It runs when someone starts it.",
  ]);
  assert.deepEqual(
    describeAgent(
      { autonomy: { level: 3 }, connectors: [{ connector: "github" }], triggers: [{ type: "schedule" }] },
      { connectorName: () => "GitHub", scheduleText: "Weekdays at 09:00" },
    ),
    [
      "It can prepare changes. A person approves each one before it happens.",
      "It reaches GitHub through its connection.",
      "It also runs on a schedule (Weekdays at 09:00) once it is active.",
    ],
  );
  assert.equal(
    describeAgent({ autonomy: { level: 4 } })[0],
    "It can act by itself, within what its connections allow.",
  );
  // Every write waits for a person under "always" and under its older name "writes".
  for (const approvalMode of ["always", "writes"]) {
    assert.equal(
      describeAgent({ autonomy: { level: 4, approvalMode } })[0],
      "It can prepare changes. A person approves each one before it happens.",
    );
  }
});

test("only an answer the person typed counts as typed", () => {
  const point = startingPoint("triage");
  assert.equal(answersTyped(BLANK_ANSWERS, null), false);
  assert.equal(answersTyped(switchStartingPoint(BLANK_ANSWERS, null, point), point), false);
  assert.equal(answersTyped({ ...BLANK_ANSWERS, audience: "  " }, null), false);
  assert.equal(answersTyped({ ...BLANK_ANSWERS, purpose: "Watch the queue" }, null), true);
  assert.equal(
    answersTyped({ ...switchStartingPoint(BLANK_ANSWERS, null, point), examples: "Short and calm" }, point),
    true,
  );
});

test("a schedule in the description is offered, and is not the name", () => {
  const cron = (text: string) => suggestedSchedule(text)?.cron;
  assert.equal(cron("Every morning, read the inbox and summarise it."), "0 9 * * *");
  assert.equal(cron("Summarise open issues every weekday morning at 7:30."), "30 7 * * 1-5");
  assert.equal(cron("Write the report each Monday at 5 pm"), "0 17 * * 1");
  assert.equal(cron("Check the queue hourly"), "0 * * * *");
  assert.equal(cron("Send the digest weekly."), "0 9 * * 1");
  assert.equal(cron("Summarise the weekly sales numbers"), undefined);
  assert.equal(cron("Send the daily report every Friday"), "0 9 * * 5");
  assert.equal(cron("Send a summary every evening"), "0 18 * * *");
  assert.equal(cron("Tidy up on the first, every month"), "0 9 1 * *");
  assert.equal(cron("Every day at 45 people ask this"), "0 9 * * *");
  assert.equal(cron("Read every issue that is new"), undefined);
  assert.equal(cron("Answer questions about everyday life"), undefined);

  assert.equal(deriveAgentName("Every morning, read the inbox and summarise it."), "Read the inbox");
  assert.equal(deriveAgentName("Summarise open issues every weekday morning at 7:30."), "Summarise open issues");
  assert.equal(deriveAgentName("Every morning"), "New agent");
});

test("a kept schedule becomes a trigger with the description as its task", () => {
  const purpose = "Every morning, read the inbox.";
  const draft = (schedule: ReturnType<typeof suggestedSchedule>) =>
    (finishAgentDraft(
      { metadata: { name: "Operations agent" }, spec: { triggers: [] } },
      { answers: { purpose, audience: "" }, point: null, timezone: "Europe/Amsterdam", schedule },
    ).spec as { triggers: unknown[] }).triggers;
  assert.deepEqual(draft(suggestedSchedule(purpose)), [
    { type: "schedule", cron: "0 9 * * *", timezone: "Europe/Amsterdam", task: purpose },
  ]);
  assert.deepEqual(draft(null), []);
});
