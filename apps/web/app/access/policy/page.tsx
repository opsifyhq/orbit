"use client";

import { GroupMappings } from "@/components/access/policy/group-mappings";
import { TeamIsolation } from "@/components/access/policy/team-isolation";
import { VisibilityRules } from "@/components/access/policy/visibility-rules";

/** The organization-wide rules: isolation between access teams, visibility, and sign-in mappings. */
export default function AccessPolicyPage() {
  return (
    <div className="space-y-8">
      <TeamIsolation />
      <VisibilityRules />
      <GroupMappings />
    </div>
  );
}
