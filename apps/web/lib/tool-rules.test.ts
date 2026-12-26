import assert from "node:assert/strict";
import { test } from "node:test";
import { EMPTY_TOOL_RULE, toolRuleActionLabel, toolRuleBody, toolRuleInWords, toolRuleWarning } from "./tool-rules.ts";

test("a rule is described by the conditions it has", () => {
  assert.equal(toolRuleInWords({}), "Every tool call");
  assert.equal(toolRuleInWords(null), "Every tool call");
  assert.equal(
    toolRuleInWords({ tool: "bash", commandRegex: "^git push", effect: "write", capability: null }),
    "tool bash · command matches ^git push · changes something",
  );
  assert.equal(toolRuleActionLabel("require_approval"), "Ask for approval");
  assert.equal(toolRuleActionLabel("something_new"), "something_new");
});

test("a new rule sends only what was filled in", () => {
  assert.deepEqual(toolRuleBody({ ...EMPTY_TOOL_RULE, name: " Ask before push ", tool: " bash ", commandRegex: "^git push" }), {
    name: "Ask before push",
    action: "require_approval",
    matcher: { tool: "bash", commandRegex: "^git push" },
  });
  assert.deepEqual(toolRuleBody({ ...EMPTY_TOOL_RULE, name: "x", action: "deny", reason: " never " }), {
    name: "x",
    action: "deny",
    matcher: {},
    reason: "never",
  });
});

test("a rule that matches more than it seems to is pointed out", () => {
  assert.match(toolRuleWarning({ ...EMPTY_TOOL_RULE, action: "deny" }) ?? "", /refuses every tool call/);
  assert.match(toolRuleWarning({ ...EMPTY_TOOL_RULE, commandRegex: "^rm" }) ?? "", /carry no command/);
  assert.match(toolRuleWarning({ ...EMPTY_TOOL_RULE, pathGlob: "secrets/**" }) ?? "", /carry no path/);
  assert.equal(toolRuleWarning({ ...EMPTY_TOOL_RULE, tool: "bash", commandRegex: "^rm" }), null);
  assert.equal(toolRuleWarning({ ...EMPTY_TOOL_RULE, action: "allow" }), null);
});
