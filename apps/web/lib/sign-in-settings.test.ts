import assert from "node:assert/strict";
import { test } from "node:test";

import { changedSignInSettings, signInForm } from "./sign-in-settings.ts";

const loaded = {
  issuer: "https://idp.example.test",
  autoProvision: true,
  groupRoles: { admins: "admin" },
  syncRoles: true,
};

test("a save sends only the fields that were changed", () => {
  const form = signInForm(loaded);
  assert.deepEqual(changedSignInSettings(form, { ...form, scopes: "openid", autoProvision: false }), {
    scopes: "openid",
    autoProvision: false,
  });
});

test("a default that the form shows for an empty setting is no change", () => {
  const form = signInForm(loaded);
  assert.equal(form.scopes, "openid profile email");
  assert.equal(form.defaultRole, "viewer");
  assert.equal(form.emailClaim, "email");
  assert.deepEqual(changedSignInSettings(form, { ...form }), {});
});
