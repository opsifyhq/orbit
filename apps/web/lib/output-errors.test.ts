import assert from "node:assert/strict";
import { test } from "node:test";

import { ADDRESS_REFUSED, explainOutputIssue, explainSendTestError, outputFieldOfPath } from "./output-errors.ts";

const NOT_LISTED =
  "ORBIT is not allowed to connect to this host: it is not on this installation's list of allowed hosts. The person who runs this ORBIT installation can add it.";
const OLDER_SERVER = "outbound host is not listed in ORBIT_OUTBOUND_ALLOWED_HOSTS (ORBIT_OUTBOUND_MODE=allowlist)";
const BLOCKED =
  "ORBIT is not allowed to connect to this address (a loopback, link-local, metadata or reserved address). The person who runs this ORBIT installation may be able to allow it.";

test("a refused address is explained without a setting name", () => {
  for (const raw of [NOT_LISTED, BLOCKED, OLDER_SERVER]) {
    const problem = explainOutputIssue("webhookUrl", raw);
    assert.equal(problem.message, ADDRESS_REFUSED);
    assert.equal(problem.refused, true);
    assert.doesNotMatch(problem.message, /ORBIT_/);
  }
  assert.match(explainOutputIssue("webhookUrl", "outbound URL is invalid or not http(s)").message, /must start with https/);
  assert.match(explainOutputIssue("webhookUrl", "outbound host could not be resolved (dns)").message, /could not be found/);
});

test("server issues land on the field they are about", () => {
  assert.equal(outputFieldOfPath("webhookUrl"), "webhookUrl");
  assert.equal(outputFieldOfPath("botToken"), "botToken");
  assert.equal(outputFieldOfPath("smtpCredential"), "smtp");
  assert.equal(outputFieldOfPath("config"), null);
  assert.equal(explainOutputIssue("botToken", "botToken is required").message, "Enter the bot token.");
  assert.equal(explainOutputIssue("config", "bucket is required").message, "bucket is required");
  assert.doesNotMatch(explainOutputIssue("config", "set ORBIT_SOMETHING first").message, /ORBIT_/);
});

test("a failed test message says why and what to check", () => {
  assert.equal(explainSendTestError("request refused (not_listed)").refused, true);
  assert.equal(explainSendTestError(NOT_LISTED).message, ADDRESS_REFUSED);
  // A stored address the installation no longer allows comes back as a validation message.
  assert.equal(explainSendTestError(`webhookUrl: ${NOT_LISTED}`).message, ADDRESS_REFUSED);
  assert.match(explainSendTestError("error sending request").message, /could not reach/);
  assert.match(explainSendTestError("webhook returned HTTP 404 Not Found").message, /Nothing receives messages/);
  assert.match(explainSendTestError("webhook returned HTTP 403 Forbidden").message, /refused the message/);
  assert.match(explainSendTestError("webhook returned HTTP 500 Internal Server Error").check ?? "", /on its side/);
  assert.match(explainSendTestError("request failed (timeout)").message, /did not answer in time/);
  assert.match(explainSendTestError("request failed (connect)").message, /Nothing accepted/);
  assert.match(explainSendTestError("output credential is missing").message, /no stored address/);
  assert.equal(explainSendTestError("something new").message, "something new");
  assert.match(explainSendTestError("").message, /did not arrive/);
});
