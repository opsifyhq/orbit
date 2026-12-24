import assert from "node:assert/strict";
import { test } from "node:test";

import {
  ApiError,
  apiErrorFromBody,
  errorStatus,
  handleUnauthorized,
  isNoAccessError,
  isPermanentClientError,
  isSessionError,
  rerunProblem,
  unwrap,
  wasRefused,
} from "./http.ts";

test("401 is a session error, 403 is a no-access error", () => {
  assert.equal(isSessionError(new ApiError(401, "unauthorized")), true);
  assert.equal(isSessionError(new ApiError(403, "forbidden")), false);
  assert.equal(isNoAccessError(new ApiError(403, "forbidden")), true);
  assert.equal(isNoAccessError(new ApiError(401, "unauthorized")), false);

  assert.equal(isSessionError(new Error("boom")), false);
  assert.equal(isNoAccessError(new Error("boom")), false);
  assert.equal(errorStatus(new ApiError(500, "boom")), 500);
  assert.equal(errorStatus(new Error("boom")), undefined);
});

test("permanent client errors exclude retryable statuses and auth failures", () => {
  assert.equal(isPermanentClientError(new ApiError(403, "forbidden")), true);
  assert.equal(isPermanentClientError(new ApiError(404, "missing")), true);
  assert.equal(isPermanentClientError(new ApiError(408, "timeout")), false);
  assert.equal(isPermanentClientError(new ApiError(429, "slow down")), false);
  assert.equal(isPermanentClientError(new ApiError(500, "boom")), false);
  assert.equal(isPermanentClientError(new Error("boom")), false);
});

test("only the API's own refusal says that nothing happened", () => {
  assert.equal(wasRefused(new ApiError(409, "conflict")), true);
  assert.equal(wasRefused(new ApiError(429, "limit")), true);
  assert.equal(wasRefused(new ApiError(408, "timeout")), false);
  assert.equal(wasRefused(new ApiError(502, "bad gateway")), false);
  assert.equal(wasRefused(new ApiError(0, "Could not reach the ORBIT API.")), false);
  assert.equal(rerunProblem(new ApiError(409, "still active")).title, "The run was not started again");
  assert.equal(rerunProblem(new ApiError(0, "No connection.")).title, "The run may have started again");
});

test("403 envelope messages survive as the no-access reason", () => {
  const error = apiErrorFromBody(403, {
    error: { code: "forbidden", message: "No ORBIT role mapped" },
  });
  assert.equal(error.status, 403);
  assert.equal(error.message, "No ORBIT role mapped");
  assert.equal(isNoAccessError(error), true);
  assert.equal(isSessionError(error), false);
});

function withFakeWindow(pathname: string, run: (assigned: string[]) => void) {
  const original = globalThis.window;
  const assigned: string[] = [];
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: {
      localStorage: { removeItem: () => {} },
      location: {
        origin: "https://orbit.example",
        pathname,
        search: "?tab=logs",
        hash: "#top",
        assign: (url: string) => assigned.push(url),
      },
    },
  });
  try {
    run(assigned);
  } finally {
    if (typeof original === "undefined") Reflect.deleteProperty(globalThis, "window");
    else Object.defineProperty(globalThis, "window", { configurable: true, value: original });
  }
}

test("an expired session redirects even when the token has already been cleared", () => {
  withFakeWindow("/agents/123", (assigned) => {
    handleUnauthorized();
    assert.deepEqual(assigned, ["/login?next=%2Fagents%2F123%3Ftab%3Dlogs%23top"]);
  });
});

test("an expired session does not redirect while already on the login page", () => {
  withFakeWindow("/login", (assigned) => {
    handleUnauthorized();
    assert.deepEqual(assigned, []);
  });
});

test("unwrap keeps the status of an error response whose body is empty", () => {
  // openapi-fetch reports an empty error body as `error: undefined` (Content-Length 0)
  // or `error: ""` (chunked), so the response status is the only signal.
  for (const error of [undefined, ""]) {
    withFakeWindow("/agents/123", (assigned) => {
      const response = new Response(null, { status: 401, statusText: "Unauthorized" });
      assert.throws(
        () => unwrap({ error, response }),
        (thrown: unknown) => thrown instanceof ApiError && thrown.status === 401,
      );
      assert.deepEqual(assigned, ["/login?next=%2Fagents%2F123%3Ftab%3Dlogs%23top"]);
    });
    const forbidden = new Response(null, { status: 403, statusText: "Forbidden" });
    assert.throws(
      () => unwrap({ error, response: forbidden }),
      (thrown: unknown) =>
        thrown instanceof ApiError && thrown.status === 403 && thrown.message === "HTTP 403 Forbidden",
    );
  }
});

test("unwrap returns data, and nothing for 204", () => {
  assert.deepEqual(unwrap({ data: { id: "a" }, response: new Response("{}", { status: 200 }) }), { id: "a" });
  assert.equal(unwrap({ response: new Response(null, { status: 204 }) }), undefined);
});
