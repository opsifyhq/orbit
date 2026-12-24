import assert from "node:assert/strict";
import { test } from "node:test";

import {
  canSendToEveryAgent,
  credentialPairMissing,
  deliveryFailed,
  deliveryReason,
  deliveryStatus,
  eventsLabel,
  linkReplaces,
  outputInput,
  outputProblem,
  outputState,
  s3EndpointIssue,
  sendsFor,
} from "./output-meta.ts";
import type { OutputView } from "./outputs.ts";

const base: OutputView = {
  id: "o1",
  name: "Alerts",
  kind: "slack",
  agentId: null,
  teamId: "t1",
  events: ["succeeded", "failed", "cancelled"],
  template: "Ping",
  enabled: true,
  hasWebhook: true,
  createdAt: "2026-01-01T00:00:00Z",
  updatedAt: "2026-01-01T00:00:00Z",
};

test("eventsLabel reads as a sentence in a fixed order", () => {
  assert.equal(eventsLabel(["failed", "succeeded", "cancelled"]), "Every finished run");
  assert.equal(eventsLabel(["failed"]), "Failed");
  assert.equal(eventsLabel(["cancelled", "failed"]), "Failed or cancelled");
  assert.equal(eventsLabel(["approval_requested"]), "Waits for approval");
  assert.equal(eventsLabel(["approval_requested", "failed"]), "Failed or waits for approval");
  assert.equal(
    eventsLabel(["approval_requested", "failed", "succeeded", "cancelled"]),
    "Every finished run, and when one waits for approval",
  );
  assert.equal(eventsLabel([]), "Never: no events chosen");
});

test("outputState says whether an output will send", () => {
  assert.equal(outputState(base), "sending");
  assert.equal(outputState({ ...base, enabled: false }), "off");
  assert.equal(outputState({ ...base, hasWebhook: false }), "incomplete");
  assert.equal(outputState({ ...base, enabled: false, events: [] }), "incomplete");
  assert.deepEqual(outputProblem({ ...base, hasWebhook: false }), { section: "destination", text: "No webhook URL" });
  assert.deepEqual(outputProblem({ ...base, events: [] }), { section: "trigger", text: "No events chosen" });
  assert.equal(outputProblem(base), null);
  // Each kind names its own credential, and all of them are fixed under the destination.
  for (const [kind, text] of [
    ["telegram", "No bot token"],
    ["smtp", "No SMTP credential"],
    ["s3", "No S3 credential"],
  ] as const) {
    assert.deepEqual(outputProblem({ ...base, kind, hasWebhook: false }), { section: "destination", text });
  }
});

test("a failed or abandoned last delivery marks an output that is on as failing", () => {
  const delivery = { id: "d", attempts: 1, createdAt: "", updatedAt: "" };
  assert.equal(outputState({ ...base, lastDelivery: { ...delivery, status: "failed" } }), "failing");
  assert.equal(outputState({ ...base, lastDelivery: { ...delivery, status: "dead" } }), "failing");
  assert.equal(outputState({ ...base, lastDelivery: { ...delivery, status: "succeeded" } }), "sending");
  assert.equal(outputState({ ...base, lastDelivery: { ...delivery, status: "pending" } }), "sending");
  // Off and incomplete say more than a stale failure.
  assert.equal(outputState({ ...base, enabled: false, lastDelivery: { ...delivery, status: "failed" } }), "off");
  assert.equal(deliveryFailed(null), false);
});

test("delivery status and reason read plainly", () => {
  assert.equal(deliveryStatus({ status: "succeeded", attempts: 1 }).label, "Delivered");
  assert.equal(deliveryStatus({ status: "pending", attempts: 0 }).label, "Queued");
  assert.equal(deliveryStatus({ status: "pending", attempts: 2 }).label, "Retrying");
  assert.equal(deliveryStatus({ status: "dead", attempts: 5 }).label, "Gave up");
  assert.equal(deliveryReason({ status: "failed", responseStatus: 404, error: "webhook returned HTTP 404" }), "HTTP 404");
  assert.equal(deliveryReason({ status: "pending", responseStatus: null, error: "timed out" }), "timed out");
  assert.equal(deliveryReason({ status: "succeeded", responseStatus: 200, error: null }), null);
});

test("outputInput carries every field and leaves the webhook URL out", () => {
  const input = outputInput(base, { enabled: false });
  assert.equal(input.enabled, false);
  assert.equal(input.teamId, "t1");
  assert.equal(input.template, "Ping");
  assert.equal("webhookUrl" in input, false);
});

test("a two-part credential is complete or left alone", () => {
  // Nothing stored: both parts are needed.
  assert.equal(credentialPairMissing("", "", false), true);
  assert.equal(credentialPairMissing("user", "", false), true);
  assert.equal(credentialPairMissing("user", "secret", false), false);
  // Stored: empty keeps it, any typed part replaces it and needs the other.
  assert.equal(credentialPairMissing("", "", true), false);
  assert.equal(credentialPairMissing("user", "", true), true);
  assert.equal(credentialPairMissing("", "secret", true), true);
  assert.equal(credentialPairMissing("", "", true, "session-token"), true);
  assert.equal(credentialPairMissing("key", "secret", true, "session-token"), false);
});

test("an S3 endpoint is only a host, as the API asks", () => {
  // The same addresses as in the test of `S3Config::endpoint_issue`.
  for (const endpoint of [
    "https://storage.example/s3",
    "https://storage.example/s3/",
    "https://storage.example?x=1",
    "https://storage.example/#/buckets",
  ]) {
    assert.match(s3EndpointIssue(endpoint) ?? "", /without a path/, endpoint);
  }
  assert.match(s3EndpointIssue("storage.example") ?? "", /must start with https/);
  for (const endpoint of ["https://storage.example", "http://127.0.0.1:9000/", " https://storage.example ", ""]) {
    assert.equal(s3EndpointIssue(endpoint), null, endpoint);
  }
});

test("only an owner or admin may send for every agent", () => {
  assert.equal(canSendToEveryAgent("owner"), true);
  assert.equal(canSendToEveryAgent("admin"), true);
  assert.equal(canSendToEveryAgent("operator"), false);
  assert.equal(canSendToEveryAgent("custom-release-manager"), false);
  assert.equal(canSendToEveryAgent(undefined), false);
});

test("a notification for every agent is linked to each agent, and to no team", () => {
  const everyAgent = { ...base, teamId: null, agentIds: [] };
  assert.ok(sendsFor(everyAgent, "agent", "a1"));
  assert.ok(!sendsFor(everyAgent, "team", "t1"));
  assert.ok(sendsFor(base, "team", "t1"));
  assert.ok(!sendsFor(base, "agent", "a1"));
  const chosen = { ...base, teamId: null, agentIds: ["a1", "a2"] };
  assert.ok(sendsFor(chosen, "agent", "a2"));
  assert.ok(!sendsFor(chosen, "agent", "a3"));
  // The single target of an older record.
  assert.ok(sendsFor({ ...base, teamId: null, agentId: "a1" }, "agent", "a1"));
});

test("linking says what the notification stops sending for", () => {
  const everyAgent = { ...base, teamId: null, agentIds: [] };
  const chosen = { ...base, teamId: null, agentIds: ["a1", "a2"] };
  assert.equal(linkReplaces(everyAgent, "team"), "every agent");
  assert.equal(linkReplaces(chosen, "team"), "2 agents");
  assert.equal(linkReplaces({ ...chosen, agentIds: ["a1"] }, "team"), "1 agent");
  assert.equal(linkReplaces(base, "team"), "another agent team");
  assert.equal(linkReplaces(base, "agent"), "an agent team");
  // One more agent beside the others takes nothing away.
  assert.equal(linkReplaces(chosen, "agent"), null);
});
