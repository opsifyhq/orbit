import { ACCESS_ROUTES } from "./access.ts";

/** Where each old tab of the Settings page is now. */
const MOVED: Record<string, string> = {
  "sign-in": "/settings/sign-in",
  sso: "/settings/sign-in",
  installation: "/settings/installation",
  platform: "/settings/installation",
  account: "/account",
  tokens: "/account#tokens",
  members: ACCESS_ROUTES.people,
  audit: "/logs",
  "auto-mode": "/settings/auto-mode",
  "self-learning": "/settings/self-learning",
};

/** The page an old `/settings#…` link means, or undefined when Settings itself is right. */
export function settingsHashTarget(hash: string): string | undefined {
  return Object.hasOwn(MOVED, hash) ? MOVED[hash] : undefined;
}
