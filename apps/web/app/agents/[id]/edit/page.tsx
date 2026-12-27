"use client";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { validationDetails } from "@/lib/http";
import { LoadFailure } from "@/components/load-failure";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { useRef, useState } from "react";
import { toast } from "sonner";

import { AgentForm } from "@/components/agents/agent-form";
import { ProposeDialog } from "@/components/changes/propose-dialog";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { EmptyState } from "@/components/ui/empty-state";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { api } from "@/lib/api";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import { changeKeys, isReviewRequired, proposeAgentChange, useChangeReview } from "@/lib/changes";
import { toastSaveFailure } from "@/lib/save-failure";
import { queryKeys, unwrap, useAgent } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import { agentSpecSchema, type AgentDefinition } from "@orbit/contracts";
import { useQueryClient } from "@tanstack/react-query";
import { RoleGate } from "@/components/role-gate";
import { useEditStart } from "@/lib/use-edit-start";

export default function EditAgentPage() {
  const params = useParams<{ id: string }>();
  // Keyed by id: moving from one edit page to another (the command palette does this
  // without a full navigation) must start a fresh editor, never carry the previous
  // object's form state or starting version into a save on this one.
  return <EditAgentEditor key={params.id} agentId={params.id} />;
}

function EditAgentEditor({ agentId }: { agentId: string }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const agent = useAgent(agentId);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  // The version this edit started from. The agent keeps refreshing in the background,
  // so the latest known version is not it; the API refuses a save based on an older one.
  const startedFrom = useRef<number | null>(null);
  // A changed name, description or label makes no version; the time shows it.
  const startedAt = useEditStart(agent.data?.updatedAt);
  const review = useChangeReview();
  // A save the review policy turned into a proposal, waiting for its reason.
  const [proposal, setProposal] = useState<{ definition: AgentDefinition; commitAccess: CommitAccess } | null>(null);
  if (agent.data && startedFrom.current === null) startedFrom.current = agent.data.currentVersion;

  if (agent.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }

  if (!agent.data) {
    return (
      <LoadFailure
        noun="agent"
        error={agent.error}
        back={{ href: "/agents", label: "Back to agents" }}
        onRetry={() => void agent.refetch()}
        retrying={agent.isFetching}
      />
    );
  }

  const parsedSpec = agentSpecSchema.safeParse(agent.data.spec);
  if (!parsedSpec.success) {
    return (
      <EmptyState
        title="Configuration cannot be loaded"
        description={parsedSpec.error.issues.map((issue) => `${issue.path.join(".")}: ${issue.message}`).join("; ")}
        action={<Button asChild><Link href={`/agents/${agentId}`}>Back to agent</Link></Button>}
      />
    );
  }
  const initial: AgentDefinition = {
    apiVersion: "orbit.io/v1",
    kind: "Agent",
    metadata: {
      name: agent.data.name,
      description: agent.data.description,
      labels: (agent.data.labels as Record<string, string>) ?? {},
    },
    spec: parsedSpec.data,
  };

  // Someone who may use the agent but not change it can still propose a change to it.
  const suggesting = agent.data.canManage === false;

  async function handleSubmit(definition: AgentDefinition, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      const updated = unwrap(
        await api.PATCH("/api/v1/agents/{agent_id}", {
          params: { path: { agent_id: agentId } },
          body: {
            definition: toAgentDefinitionBody(definition),
            expectedVersion: startedFrom.current ?? undefined,
            expectedUpdatedAt: startedAt.current ?? undefined,
          },
        }),
      );
      // Access changes are committed only now that the agent itself was saved.
      const accessSaved = await commitAccess();
      // This save is now the baseline; the refresh below must not look like someone else's.
      startedFrom.current = updated.currentVersion;
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents() });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      await queryClient.invalidateQueries({ queryKey: queryKeys.agent(agentId) });
      startedAt.current = null;
      // Name, description and labels are saved in place; only a changed spec is a new version.
      const version = (updated as { currentVersion?: number }).currentVersion;
      const outcome = resourceSaveOutcome({
        saved: version && version > agent.data!.currentVersion ? `Version ${version} created` : "Agent saved",
        href: `/agents/${agentId}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
    } catch (error) {
      if (isReviewRequired(error)) {
        // Name, description and labels save directly; a changed configuration is proposed.
        void queryClient.invalidateQueries({ queryKey: changeKeys.review });
        setProposal({ definition, commitAccess });
      } else {
        const details = validationDetails(error);
        setServerIssues(details);
        toastSaveFailure(error, details);
      }
    } finally {
      setSubmitting(false);
    }
  }

  async function submitProposal(reason: string) {
    if (!proposal) return;
    setSubmitting(true);
    try {
      // Name, description and labels are not reviewed: save them now. The proposal
      // carries only the configuration.
      const { name, description, labels } = proposal.definition.metadata;
      const current = agent.data!;
      const metadataChanged =
        !suggesting &&
        (name !== current.name ||
          (description ?? "") !== (current.description ?? "") ||
          JSON.stringify(labels ?? {}) !== JSON.stringify(current.labels ?? {}));
      if (metadataChanged) {
        unwrap(
          await api.PATCH("/api/v1/agents/{agent_id}", {
            params: { path: { agent_id: agentId } },
            body: { name, description, labels, expectedUpdatedAt: startedAt.current ?? undefined },
          }),
        );
      }
      const created = await proposeAgentChange(agentId, {
        definition: toAgentDefinitionBody(proposal.definition),
        reason,
        baseVersion: startedFrom.current ?? agent.data!.currentVersion,
      });
      // Access is not reviewed; it is saved now.
      const accessSaved = await proposal.commitAccess();
      setProposal(null);
      await queryClient.invalidateQueries({ queryKey: changeKeys.lists });
      await queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      const outcome = resourceSaveOutcome({
        saved: "Change submitted for review",
        href: `/changes/${created.id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
    } catch (error) {
      if (errorMessage(error).startsWith("nothing to propose")) {
        if (suggesting) {
          setProposal(null);
          toast.info("Nothing changed, so there is nothing to review.");
          return;
        }
        // Name, description and labels were saved above; like access, they need no review.
        const accessSaved = await proposal.commitAccess();
        setProposal(null);
        await queryClient.invalidateQueries({ queryKey: queryKeys.agent(agentId) });
        const outcome = resourceSaveOutcome({
          saved: "Name, description and labels are saved and nothing needs a review",
          href: `/agents/${agentId}`,
          accessSaved,
        });
        toast[outcome.tone](outcome.message);
        if (outcome.href) router.push(outcome.href);
        return;
      }
      const details = validationDetails(error);
      setServerIssues(details);
      toastSaveFailure(error, details);
    } finally {
      setSubmitting(false);
    }
  }

  const reviewed = review.data?.reviewRequiredForMe === true;
  const propose = async (definition: AgentDefinition, commitAccess: CommitAccess) => setProposal({ definition, commitAccess });
  // With review on, Save itself becomes a proposal; without it, proposing is a choice.
  const offerProposal = review.isSuccess && !reviewed && !suggesting;

  const movedOn = startedFrom.current !== null && agent.data.currentVersion > startedFrom.current;

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: `/agents/${agentId}`, label: agent.data.name }}
        title={suggesting ? `Propose a change to ${agent.data.name}` : `Agent Studio: ${agent.data.name}`}
        description={
          !agent.data.canUse
            ? undefined
            : suggesting
              ? "You cannot change this agent yourself. What you change here goes to a reviewer, and takes effect once it is approved. Its name, description and access are not part of a proposal."
              : reviewed
                ? "Configuration changes are reviewed before they take effect; name, description and labels save directly. Past executions keep the configuration they ran with."
                : "A changed configuration is saved as a new version; name and description save in place. Past executions keep the configuration they ran with."
        }
      />
      {movedOn ? (
        <Callout
          tone="warning"
          title={`Someone saved version ${agent.data.currentVersion} while you were editing`}
          action={
            <Button size="sm" variant="outline" onClick={() => window.location.reload()}>
              Reload
            </Button>
          }
        >
          You started from version {startedFrom.current}. Saving now would be refused so their
          changes are not overwritten. Copy anything you want to keep, then reload.
        </Callout>
      ) : null}
      <RoleGate
        permission="agents:write"
        canManage={agent.data.canUse}
        need="use"
        action={suggesting ? "propose a change to this agent" : "edit this agent"}
      >
        <AgentForm
          serverIssues={serverIssues}
          initial={initial}
          submitLabel={suggesting ? "Propose change" : "Save changes"}
          cancelHref={`/agents/${agentId}`}
          submitting={submitting}
          onSubmit={suggesting ? propose : handleSubmit}
          resourceId={agentId}
          onPropose={offerProposal ? propose : undefined}
          proposalOnly={suggesting}
        />
      </RoleGate>
      <ProposeDialog
        open={proposal !== null}
        description={
          suggesting
            ? "A reviewer sees your reason and a comparison with the current version."
            : reviewed
              ? undefined
              : "The configuration change waits for a reviewer instead of taking effect now. Name and description save now; a reviewer sees your reason and a comparison with the current version."
        }
        onOpenChange={(open) => (open ? null : setProposal(null))}
        submitting={submitting}
        onSubmit={(reason) => void submitProposal(reason)}
      />
    </div>
  );
}
