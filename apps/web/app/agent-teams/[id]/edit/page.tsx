"use client";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { LoadFailure } from "@/components/load-failure";
import { useRef, useState } from "react";
import { useParams, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { TeamForm } from "@/components/teams/team-form";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { queryKeys, useAgentTeam } from "@/lib/queries";
import { updateAgentTeam, type TeamInput } from "@/lib/teams";
import type { AgentTeam } from "@/lib/types";
import { validationDetails } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

export default function EditAgentTeamPage() {
  const params = useParams<{ id: string }>();
  // Keyed by id: moving from one edit page to another (the command palette does this
  // without a full navigation) must start a fresh editor, never carry the previous
  // object's form state or starting version into a save on this one.
  return <EditAgentTeamEditor key={params.id} teamId={params.id} />;
}

function EditAgentTeamEditor({ teamId }: { teamId: string }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const team = useAgentTeam(teamId);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  // The version this edit started from. The team keeps refreshing in the background, so
  // the latest fetched version is not it; the API refuses a save based on an older one.
  const startedFrom = useRef<string | null>(null);
  if (team.data && startedFrom.current === null) startedFrom.current = team.data.updatedAt;

  if (team.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!team.data) {
    return (
      <LoadFailure
        noun="agent team"
        error={team.error}
        back={{ href: "/agent-teams", label: "Back to agent teams" }}
        onRetry={() => void team.refetch()}
        retrying={team.isFetching}
      />
    );
  }

  async function handleSubmit(input: TeamInput, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      // Refused with 409 if someone else saved the team after this edit started.
      const updated = await updateAgentTeam(teamId, { ...input, expectedUpdatedAt: startedFrom.current ?? undefined });
      // This save is now the baseline; the refresh below must not look like someone else's.
      startedFrom.current = updated.updatedAt;
      const accessSaved = await commitAccess();
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.agentTeams }),
        queryClient.invalidateQueries({ queryKey: queryKeys.agentTeam(teamId) }),
      ]);
      // Saving access also moves updatedAt. If the page stays open (access failed), a
      // retry must start from the team as this save left it, not get a 409 from itself.
      startedFrom.current =
        queryClient.getQueryData<AgentTeam>(queryKeys.agentTeam(teamId))?.updatedAt ?? startedFrom.current;
      const outcome = resourceSaveOutcome({
        mode: "edit",
        saved: "Agent team saved",
        href: `/agent-teams/${teamId}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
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
        back={{ href: `/agent-teams/${teamId}`, label: team.data.name }}
        title={`Team Studio: ${team.data.name}`}
        description="Changes apply to runs started after you save."
      />
      <RoleGate permission="settings:write" action="edit agent teams">
        <TeamForm
          team={team.data}
          submitLabel="Save changes"
          submitting={submitting}
          onSubmit={handleSubmit}
          cancelHref={`/agent-teams/${teamId}`}
          serverIssues={serverIssues}
        />
      </RoleGate>
    </div>
  );
}
