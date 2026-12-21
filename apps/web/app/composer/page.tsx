"use client";

import { useEffect, useState } from "react";

import { GuidedComposer } from "@/components/composer/guided-composer";
import { RoleGate, useCan } from "@/components/role-gate";
import { Card } from "@/components/ui/card";
import { PageHeader } from "@/components/ui/page-header";

type Resource = "agent" | "skill" | "team";

export default function ComposerPage() {
  const [resource, setResource] = useState<Resource>("agent");
  // An agent team is created with the permission Team Studio asks for; others are not offered one.
  const canCreateTeams = useCan("settings:write");
  useEffect(() => {
    const value = new URLSearchParams(window.location.search).get("resource");
    if (value === "agent" || value === "skill" || value === "team") setResource(value);
  }, []);
  return (
    <div className="mx-auto max-w-4xl space-y-6">
      <PageHeader
        title="Guided setup"
        description={`Answer a few plain questions and get a draft of ${
          canCreateTeams.allowed ? "an agent, a skill or an agent team" : "an agent or a skill"
        } to review. It works without a model provider. Nothing is saved until you choose Create.`}
      />
      <RoleGate permission="agents:write" action="use guided setup">
        <Card className="p-3 sm:p-5">
          {/* Inside the gate the role is known, so the choices do not change after they show. */}
          <GuidedComposer
            key={resource}
            resources={canCreateTeams.allowed ? ["agent", "skill", "team"] : ["agent", "skill"]}
            initialResource={resource}
          />
        </Card>
      </RoleGate>
    </div>
  );
}
