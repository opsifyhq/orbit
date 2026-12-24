import assert from "node:assert/strict";
import { test } from "node:test";

import type { ExecutionEventRecord } from "@/lib/types";
import { describeEvent } from "./execution-events.ts";

function status(message: string, payload: Record<string, unknown> = {}): ExecutionEventRecord {
  return {
    id: 1,
    seq: 1,
    orgId: "org",
    executionId: "execution",
    kind: "status",
    level: "info",
    message,
    data: payload,
    createdAt: "2026-01-01T10:00:00Z",
  };
}

test("old broker events no longer claim GitHub tools", () => {
  const view = describeEvent(status("policy-enforcing tool broker ready (0 GitHub tools)"));
  assert.equal(view.title, "0 connector tools made available to the agent");
  assert.equal(view.detail, undefined);
});

test("broker events list the tools that were made available", () => {
  const view = describeEvent(
    status("policy-enforcing tool broker ready (2 connector tools)", {
      broker: "orbit",
      tools: 2,
      connectors: ["exchange"],
      toolNames: ["exchange_mail_search", "exchange_mail_mark_read"],
    }),
  );
  assert.equal(view.title, "2 connector tools made available to the agent");
  assert.equal(view.detail, "exchange_mail_search, exchange_mail_mark_read");
});

test("auto mode events show classifier rationale without exposing arguments", () => {
  const view = describeEvent({
    ...status("Auto mode allowed a tool call", {
      source: "auto_mode",
      outcome: "allow",
      decisionSource: "model",
      reason: "read-only command",
      risk: "low",
      tokens: 42,
      model: "reviewer",
    }),
    kind: "log",
  });
  assert.equal(view.label, "Auto mode");
  assert.equal(view.title, "Auto mode allowed a tool call");
  assert.match(view.detail ?? "", /read-only command/);
  assert.match(view.detail ?? "", /model reviewer/);
  assert.equal(view.badge?.text, "Allowed");
});

test("memory retrieved and stored events show counts and previews", () => {
  const retrieved = describeEvent({
    ...status("memory retrieved: 2 entries (42 bytes)", {
      source: "memory",
      event: "retrieved",
      count: 2,
      bytes: 42,
      entries: [
        { id: "a", kind: "preference", bytes: 20, preview: "Report amounts in EUR" },
        { id: "b", kind: "summary", bytes: 22, preview: "Last run saw pod-1 unhealthy" },
      ],
    }),
    kind: "log",
  });
  assert.equal(retrieved.label, "Memory");
  assert.equal(retrieved.badge?.text, "Retrieved");
  assert.match(retrieved.detail ?? "", /preference: Report amounts in EUR/);
  assert.match(retrieved.detail ?? "", /summary: Last run saw pod-1 unhealthy/);

  const stored = describeEvent({
    ...status("memory stored: run summary (30 bytes)", {
      source: "memory",
      event: "stored",
      kind: "summary",
      bytes: 30,
      preview: "Task: check pods\nOutcome: all healthy",
    }),
    kind: "log",
  });
  assert.equal(stored.badge?.text, "Stored");
  assert.match(stored.detail ?? "", /Task: check pods/);
});

test("a long value is cut between words and says so", () => {
  const event = {
    kind: "tool_call",
    message: "issues.update executed",
    data: { capability: "issues.update", arguments: { title: "Update the release notes ".repeat(10) } },
  } as unknown as Parameters<typeof describeEvent>[0];
  const detail = describeEvent(event).detail ?? "";
  assert.match(detail, /^title: Update the release notes .*(Update|the|release|notes)…$/);
});
