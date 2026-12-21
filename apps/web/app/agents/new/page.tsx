"use client";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { validationDetails } from "@/lib/http";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { AgentForm } from "@/components/agents/agent-form";
import { PageHeader } from "@/components/ui/page-header";
import { api } from "@/lib/api";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import { queryKeys, unwrap } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import type { AgentDefinition } from "@orbit/contracts";
import { RoleGate } from "@/components/role-gate";

export default function NewAgentPage() {
  const router = useRouter();
  const queryClient = useQueryClient();
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  const [returnToWork, setReturnToWork] = useState(false);
  const [prefill, setPrefill] = useState<AgentDefinition | undefined>();
  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    setReturnToWork(params.get("returnTo") === "work");
    if (params.get("composer") === "1") {
      try {
        const raw = window.sessionStorage.getItem("orbit:composer:agent");
        if (raw) setPrefill(JSON.parse(raw) as AgentDefinition);
      } catch { /* ignore malformed draft */ }
    }
  }, []);

  async function handleSubmit(definition: AgentDefinition, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      const created = unwrap(
        await api.POST("/api/v1/agents", {
          body: toAgentDefinitionBody(definition),
        }),
      );
      const accessSaved = await commitAccess(created.id);
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents() });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      const outcome = resourceSaveOutcome({
        mode: "create",
        saved: "Agent created",
        href: `/agents/${created.id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (returnToWork && accessSaved) {
        router.push(`/work?createdAgent=${created.id}`);
      } else if (outcome.href) router.push(outcome.href);
    } catch (error) {
      const details = validationDetails(error);
      setServerIssues(details);
      toast.error(details.length > 1 ? "Fix the highlighted fields" : errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={returnToWork ? { href: "/work", label: "Start work" } : { href: "/agents", label: "Agents" }}
        title="New agent"
        description="Define who the agent is, what it does and how much it may do alone. Saving creates version 1."
      />
      <RoleGate permission="agents:write" action="create agents">
        <AgentForm
          key={prefill ? "composer-agent" : "new-agent"}
          initial={prefill}
          serverIssues={serverIssues}
          submitLabel="Create agent"
          submitting={submitting}
          onSubmit={handleSubmit}
        />
      </RoleGate>
    </div>
  );
}
