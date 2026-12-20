"use client";

import { BuiltinRoles } from "@/components/access/roles/builtin-roles";
import { CustomRoles } from "@/components/access/roles/custom-roles";
import { RoleAbilities } from "@/components/access/roles/role-abilities";

/** What each organization role may do: the four built-in roles and any custom ones. */
export default function AccessRolesPage() {
  return (
    <div className="space-y-8">
      <RoleAbilities />
      <BuiltinRoles />
      <CustomRoles />
    </div>
  );
}
