"use client";

import { Card } from "@/components/ui/card";
import { Section } from "@/components/ui/section";
import { VISIBILITY_RULES } from "@/lib/access";

import { DocLink } from "./doc-link";
import { useAccessSettings } from "./team-isolation";

/** Who sees a resource for each visibility, with the isolation switch's current effect. */
export function VisibilityRules() {
  const policy = useAccessSettings();
  const isolation = policy.data?.teamIsolation;
  return (
    <Section
      title="Who can see a resource"
      description={
        <>
          Agents, skills, connections, model providers and the other shared resources each have an owner, an
          owning access team and a visibility. <DocLink doc="guide/access-teams" />
        </>
      }
    >
      <Card className="overflow-hidden">
        <dl>
          {VISIBILITY_RULES.map((rule) => (
            <div
              key={rule.value}
              className="grid gap-0.5 border-b px-4 py-3 last:border-b-0 sm:grid-cols-[9rem_minmax(0,1fr)] sm:gap-x-6 sm:px-5"
            >
              <dt className="text-sm font-semibold">{rule.label}</dt>
              <dd className="text-sm text-muted-foreground">
                {rule.detail}
                {rule.value === "private" && isolation ? (
                  <span className="mt-0.5 block text-[13px]">
                    Strict team isolation is on: every member of the owning access team also sees it.
                  </span>
                ) : null}
                {rule.value === "org" && isolation !== undefined ? (
                  <span className="mt-0.5 block text-[13px]">
                    {isolation
                      ? "Strict team isolation is on: an access team's organization-wide resources are visible only to that team."
                      : "Strict team isolation is off: organization-wide resources are visible to everyone."}
                  </span>
                ) : null}
              </dd>
            </div>
          ))}
        </dl>
      </Card>
    </Section>
  );
}
