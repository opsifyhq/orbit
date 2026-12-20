import { Check, X } from "lucide-react";

import { DocLink } from "@/components/access/policy/doc-link";
import { Card } from "@/components/ui/card";
import { Section } from "@/components/ui/section";
import { BUILTIN_ORG_ROLES, orgRoleLabel, roleAbilityTable } from "@/lib/access";
import { cn } from "@/lib/utils";

/** Yes or No as a word with an icon, so the answer never rests on colour. */
function Answer({ yes }: { yes: boolean }) {
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 text-sm",
        yes ? "font-medium text-foreground" : "text-muted-foreground",
      )}
    >
      {yes ? (
        <Check className="h-3.5 w-3.5 shrink-0 text-success" aria-hidden />
      ) : (
        <X className="h-3.5 w-3.5 shrink-0" aria-hidden />
      )}
      {yes ? "Yes" : "No"}
    </span>
  );
}

/**
 * "Can this role…?" for the four built-in roles. A table from `sm` up. On a phone each
 * action is a block with the four answers under it, each labelled with its role, so
 * nothing scrolls sideways.
 */
export function RoleAbilities() {
  const rows = roleAbilityTable();
  return (
    <Section
      title="What each role can do"
      description={
        <>
          Every person has one organization role. It decides what they may do; their access teams decide
          which resources they see. <DocLink doc="guide/rbac#which-role-should-i-give">Which role to give</DocLink>
        </>
      }
    >
      <Card className="overflow-hidden">
        <table className="block w-full border-collapse text-left sm:table">
          <caption className="sr-only">What Owners, Admins, Operators and Viewers can do</caption>
          <thead className="hidden bg-subtle sm:table-header-group">
            <tr>
              <th scope="col" className="px-5 py-2.5 text-[13px] font-medium text-muted-foreground">
                Can they…
              </th>
              {BUILTIN_ORG_ROLES.map((role) => (
                <th key={role} scope="col" className="w-24 px-3 py-2.5 text-[13px] font-medium text-muted-foreground">
                  {orgRoleLabel(role)}
                </th>
              ))}
            </tr>
          </thead>
          <tbody className="block sm:table-row-group">
            {rows.map((row) => (
              <tr
                key={row.action}
                className="grid grid-cols-4 gap-x-2 gap-y-1.5 border-b px-4 py-3 last:border-b-0 sm:table-row sm:px-0 sm:py-0"
              >
                <th scope="row" className="col-span-4 text-sm font-medium sm:px-5 sm:py-2.5">
                  {row.action}
                </th>
                {BUILTIN_ORG_ROLES.map((role) => (
                  <td key={role} className="min-w-0 sm:px-3 sm:py-2.5">
                    <span className="block text-xs text-muted-foreground sm:hidden">{orgRoleLabel(role)}</span>
                    <Answer yes={row.can[role]} />
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </Card>
      <p className="max-w-[68ch] text-[13px] text-muted-foreground">
        Only an Owner can build agent teams, manage workers, set up notifications and change settings. An
        Admin cannot. A custom role can, when it includes the permission to change installation settings.
      </p>
    </Section>
  );
}
