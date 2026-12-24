import { BUILTIN_ROLE_PERMISSIONS, hasPermission, orgRoleLabel } from "./access.ts";

/**
 * Words for "this role cannot do that" (#950 U7). The platform decides what a role may do;
 * these only say it in a sentence, so nobody reads a permission code or fills in a form
 * the platform will refuse.
 */

const PLURAL: Record<string, string> = {
  owner: "Owners",
  admin: "Admins",
  operator: "Operators",
  viewer: "Viewers",
};

/** "Viewers", or for a custom role "People with the Auditor role". */
export function rolePlural(role: string | undefined): string {
  if (!role) return "People with your role";
  return PLURAL[role] ?? `People with the ${orgRoleLabel(role)} role`;
}

/** Who to ask: the built-in roles that hold `permission`, as "an Owner" or "an Owner or Admin". */
export function whoCan(permission: string): string {
  const roles = (Object.keys(BUILTIN_ROLE_PERMISSIONS) as Array<keyof typeof BUILTIN_ROLE_PERMISSIONS>)
    .filter((role) => hasPermission(BUILTIN_ROLE_PERMISSIONS[role], permission))
    .map((role) => orgRoleLabel(role));
  if (roles.length === 0) return "an Owner";
  const article = (name: string) => (/^[AEIOU]/.test(name) ? `an ${name}` : `a ${name}`);
  if (roles.length === 1) return article(roles[0]);
  return `${article(roles[0])}${roles.length > 2 ? ", " : " or "}${roles.slice(1, -1).join(", ")}${roles.length > 2 ? " or " : ""}${roles[roles.length - 1]}`;
}

/** What an action on one item takes: to change the item, or only to use it. */
export type ItemNeed = "manage" | "use";

/**
 * For a role that may do the action in general, but not to this item: the platform lets
 * only the item's owner, a lead of the team that owns it, an Owner or an Admin change it.
 * The members of that team may use it as well, its viewers may not.
 */
export function ownerOnlySentence(action: string, need: ItemNeed = "manage"): string {
  return `Only the owner of this item, a lead${need === "use" ? " or member" : ""} of its team, an Owner or an Admin can ${action}.`;
}

/** "Viewers cannot create agents. Ask an Owner, Admin or Operator." */
export function cannotSentence(role: string | undefined, permission: string, action: string): string {
  return `${rolePlural(role)} cannot ${action}. Ask ${whoCan(permission)}.`;
}

/** Who can decide a request that this person sees but may not decide; null when they may. */
export function whoDecides(request: { canDecide: boolean; needsOtherApprover: boolean }): string | null {
  if (request.canDecide) return null;
  return request.needsOtherApprover
    ? "You started this run, so somebody else has to decide."
    : "Only the owner of this agent, a lead or member of its team, an Owner or an Admin can decide this, if their role decides approvals.";
}
