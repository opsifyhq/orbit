import type { components } from "@orbit/api-client";

type OidcSettings = components["schemas"]["OidcSettings"];

/** What the sign-in form shows for the settings it loaded. */
export function signInForm(loaded: Partial<OidcSettings>) {
  return {
    issuer: loaded.issuer ?? "",
    clientId: loaded.clientId ?? "",
    redirectUri: loaded.redirectUri ?? "",
    scopes: loaded.scopes || "openid profile email",
    audience: loaded.audience ?? "",
    jwksUrl: loaded.jwksUrl ?? "",
    autoProvision: loaded.autoProvision ?? true,
    defaultRole: loaded.defaultRole || "viewer",
    emailClaim: loaded.emailClaim || "email",
  };
}

export type SignInForm = ReturnType<typeof signInForm>;

/**
 * Only what somebody changed in the form: the API keeps the rest as it is stored now, which
 * may be newer than what this page loaded.
 */
export function changedSignInSettings(initial: SignInForm, edited: SignInForm): Partial<SignInForm> {
  return Object.fromEntries(
    Object.entries(edited).filter(([key, value]) => value !== initial[key as keyof SignInForm]),
  );
}
