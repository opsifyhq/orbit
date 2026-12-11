import { DocLink } from "@/components/access/policy/doc-link";
import { Card } from "@/components/ui/card";
import { Section } from "@/components/ui/section";
import {
  ALL_PERMISSIONS,
  BUILTIN_ORG_ROLES,
  BUILTIN_ROLE_PERMISSIONS,
  ORG_ROLE_HINTS,
  orgRoleLabel,
  permissionLabel,
} from "@/lib/access";

/**
 * `ORG_ROLE_HINTS.operator` says operators decide approvals, which the API does not allow
 * (`approvals:decide` is Admin and Owner only). Next to a permission list that would
 * contradict itself, so this page states the operator role from its permissions.
 */
const HINTS: Record<string, string> = {
  ...ORG_ROLE_HINTS,
  operator: "Builds and runs agents and manages connections and triggers; no approvals or installation settings.",
};

/** The shorter honest description of a permission set: everything, everything but, or only. */
function grantSummary(granted: readonly string[]): { lead: string; items: string[] } {
  const missing = ALL_PERMISSIONS.filter((permission) => !granted.includes(permission));
  if (missing.length === 0) return { lead: "Every permission", items: [] };
  if (missing.length <= granted.length) {
    return { lead: "Everything except", items: missing.map(permissionLabel) };
  }
  return { lead: "Only", items: granted.map(permissionLabel) };
}

/** The four roles every installation has, with what each may do. */
export function BuiltinRoles() {
  return (
    <Section
      title="Built-in roles"
      description={
        <>
          Every person has one organization role. It decides what they may do; their access teams decide
          which resources they see. <DocLink doc="guide/rbac" />
        </>
      }
    >
      <Card className="overflow-hidden">
        <ul>
          {BUILTIN_ORG_ROLES.map((role) => {
            const granted = BUILTIN_ROLE_PERMISSIONS[role];
            const summary = grantSummary(granted);
            return (
              <li
                key={role}
                className="grid gap-1 border-b px-4 py-3.5 last:border-b-0 sm:grid-cols-[9rem_minmax(0,1fr)] sm:gap-x-6 sm:px-5"
              >
                <div className="flex items-baseline justify-between gap-3 sm:block">
                  <p className="text-sm font-semibold">{orgRoleLabel(role)}</p>
                  <p className="tabular text-xs text-muted-foreground sm:mt-0.5">
                    {granted.length} of {ALL_PERMISSIONS.length} permissions
                  </p>
                </div>
                <div className="min-w-0 space-y-1">
                  <p className="text-sm">{HINTS[role]}</p>
                  <p className="text-[13px] text-muted-foreground">
                    <span className="font-medium text-foreground/80">{summary.lead}</span>
                    {summary.items.length ? `: ${summary.items.join(", ")}.` : "."}
                  </p>
                </div>
              </li>
            );
          })}
        </ul>
      </Card>
    </Section>
  );
}
