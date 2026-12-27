import assert from "node:assert/strict";
import { test } from "node:test";

import { beginOidcLogin } from "./oidc.ts";

test("a browser without crypto.subtle (plain HTTP) is told that single sign-on needs HTTPS", async (t) => {
  const own = Object.getOwnPropertyDescriptor(globalThis, "crypto")!;
  Object.defineProperty(globalThis, "crypto", { value: {}, configurable: true });
  t.after(() => Object.defineProperty(globalThis, "crypto", own));
  await assert.rejects(beginOidcLogin(), { message: "Single sign-on needs HTTPS. Open ORBIT at its https address." });
});
