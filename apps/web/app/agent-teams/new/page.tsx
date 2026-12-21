"use client";

import { useEffect, useState } from "react";
import { useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { TeamForm } from "@/components/teams/team-form";
import { PageHeader } from "@/components/ui/page-header";
import { queryKeys } from "@/lib/queries";
import { createAgentTeam, type TeamInput } from "@/lib/teams";
import { validationDetails } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

export default function NewAgentTeamPage() {
  const router = useRouter();
  const queryClient = useQueryClient();
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  const [returnToWork, setReturnToWork] = useState(false);
  const [prefill, setPrefill] = useState<{ name?: string; description?: string; instructions?: string; mode?: "pipeline" | "native" | "workflow"; agentIds?: string[] } | undefined>();
  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    setReturnToWork(params.get("returnTo") === "work");
    if (params.get("composer") === "1") {
      try {
        const raw = window.sessionStorage.getItem("orbit:composer:team");
        if (raw) setPrefill(JSON.parse(raw));
      } catch { /* ignore malformed draft */ }
    }
  }, []);

  async function handleSubmit(input: TeamInput, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      const team = await createAgentTeam(input);
      const accessSaved = await commitAccess(team.id);
      await queryClient.invalidateQueries({ queryKey: queryKeys.agentTeams });
      const outcome = resourceSaveOutcome({
        mode: "create",
        saved: "Agent team created",
        href: `/agent-teams/${team.id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (returnToWork && accessSaved) {
        router.push(`/work?createdTeam=${team.id}`);
      } else if (outcome.href) router.push(outcome.href);
    } catch (error) {
      const details = validationDetails(error);
      setServerIssues(details);
      toast.error(details.length > 1 ? "Fix the highlighted sections" : errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={returnToWork ? { href: "/work", label: "Start work" } : { href: "/agent-teams", label: "Agent teams" }}
        title="Team Studio: new agent team"
        description="Give the team a goal, choose its agents and how they work together. Everything after Agents is optional."
      />
      <RoleGate permission="settings:write" action="create agent teams">
        <TeamForm key={prefill ? "composer-team" : "new-team"} initial={prefill} submitLabel="Create agent team" submitting={submitting} onSubmit={handleSubmit} cancelHref={returnToWork ? "/work" : "/agent-teams"} serverIssues={serverIssues} />
      </RoleGate>
    </div>
  );
}
