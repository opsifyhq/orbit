"use client";

import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { DescriptionList } from "@/components/ui/description-list";
import { Disclosure } from "@/components/ui/disclosure";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { orgRoleLabel, permissionLabel } from "@/lib/access";
import { useMe } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";

const SIGN_IN_METHODS: Record<string, string> = {
  dev: "Development sign-in",
  oidc: "Single sign-on",
  apitoken: "API token",
  api_token: "API token",
  anonymous: "Not signed in",
};

/** Who you are in ORBIT: name, email, organization role and what that role allows. */
export function AccountDetails() {
  const me = useMe();

  if (me.isLoading) return <Skeleton className="h-56 rounded-xl" />;
  if (!me.data) {
    return (
      <Callout tone="danger" title="Could not load your account">
        {errorMessage(me.error)}
      </Callout>
    );
  }
  const { user, organization, permissions, authMethod } = me.data;
  const role = orgRoleLabel(user.role);

  return (
    <Section title="Account details">
      <Card className="p-4 sm:p-5">
        <DescriptionList
          items={[
            { label: "Name", value: user.displayName },
            { label: "Email", value: user.email },
            { label: "Organization", value: organization.name },
            { label: "Role", value: <Badge variant="default">{role}</Badge> },
            { label: "Signed in with", value: SIGN_IN_METHODS[authMethod] ?? authMethod },
          ]}
        />
      </Card>
      <Disclosure
        title={`What ${role} can do`}
        summary={`${permissions.length} permission${permissions.length === 1 ? "" : "s"}`}
      >
        {permissions.length ? (
          <ul className="grid gap-x-6 gap-y-1.5 text-[13px] sm:grid-cols-2" aria-label="Your permissions">
            {permissions.map((permission) => (
              <li key={permission} title={permission}>
                {permissionLabel(permission)}
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-sm text-muted-foreground">Your role has no permissions.</p>
        )}
      </Disclosure>
    </Section>
  );
}
