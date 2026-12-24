"use client";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { LoadFailure } from "@/components/load-failure";
import { useRef, useState } from "react";
import { useParams, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { ProposeDialog } from "@/components/changes/propose-dialog";
import { SkillForm, type SkillInput } from "@/components/skills/skill-form";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { changeKeys, isReviewRequired, proposeSkillChange, useChangeReview } from "@/lib/changes";
import { queryKeys, useSkill } from "@/lib/queries";
import { updateSkill, validationDetails } from "@/lib/skills";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

export default function EditSkillPage() {
  const params = useParams<{ id: string }>();
  // Keyed by id: moving from one edit page to another (the command palette does this
  // without a full navigation) must start a fresh editor, never carry the previous
  // object's form state or starting version into a save on this one.
  return <EditSkillEditor key={params.id} skillId={params.id} />;
}

function EditSkillEditor({ skillId }: { skillId: string }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const skill = useSkill(skillId);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  const review = useChangeReview();
  // The version this edit started from; a save against an older one is refused (409).
  const startedFrom = useRef<number | null>(null);
  if (skill.data && startedFrom.current === null) startedFrom.current = skill.data.version;
  // A save the review policy turned into a proposal, waiting for its reason.
  const [proposal, setProposal] = useState<{ input: SkillInput; commitAccess: CommitAccess } | null>(null);

  if (skill.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!skill.data) {
    return (
      <LoadFailure
        noun="skill"
        error={skill.error}
        back={{ href: "/skills", label: "Back to skills" }}
        onRetry={() => void skill.refetch()}
        retrying={skill.isFetching}
      />
    );
  }

  // Someone who may use the skill but not change it can still propose a change to it.
  const suggesting = skill.data.canManage === false;

  async function handleSubmit(input: SkillInput, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      const updated = await updateSkill(skillId, input, startedFrom.current ?? undefined);
      startedFrom.current = updated.version;
      const accessSaved = await commitAccess();
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.skills }),
        queryClient.invalidateQueries({ queryKey: queryKeys.skill(skillId) }),
      ]);
      const outcome = resourceSaveOutcome({
        mode: "edit",
        saved: `Saved as version ${updated.version}`,
        href: `/skills/${skillId}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
    } catch (error) {
      if (isReviewRequired(error)) {
        void queryClient.invalidateQueries({ queryKey: changeKeys.review });
        setProposal({ input, commitAccess });
      } else {
        setServerIssues(validationDetails(error));
        toast.error(errorMessage(error));
      }
    } finally {
      setSubmitting(false);
    }
  }

  async function submitProposal(reason: string) {
    if (!proposal) return;
    setSubmitting(true);
    try {
      const { name, description, content, files, requiredTools } = proposal.input;
      const created = await proposeSkillChange(skillId, {
        name,
        description,
        content,
        files,
        requiredTools,
        reason,
        baseVersion: startedFrom.current ?? skill.data!.version,
      });
      // Access is not reviewed; it is saved now.
      const accessSaved = await proposal.commitAccess();
      setProposal(null);
      await queryClient.invalidateQueries({ queryKey: changeKeys.lists });
      await queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      const outcome = resourceSaveOutcome({
        mode: "edit",
        saved: "Change submitted for review",
        href: `/changes/${created.id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
    } catch (error) {
      if (errorMessage(error).startsWith("nothing to propose")) {
        // Access is not reviewed; a refused change of it says so itself.
        await proposal.commitAccess();
        setProposal(null);
        toast.info("The skill itself did not change, so there is nothing to review.");
        return;
      }
      setServerIssues(validationDetails(error));
      toast.error(errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  const movedOn = startedFrom.current !== null && skill.data.version > startedFrom.current;
  const reviewed = review.data?.reviewRequiredForMe === true;
  // With review on, Save itself becomes a proposal; without it, proposing is a choice.
  const offerProposal = review.isSuccess && !reviewed && !suggesting;
  const propose = async (input: SkillInput, commitAccess: CommitAccess) => setProposal({ input, commitAccess });

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: `/skills/${skillId}`, label: skill.data.name }}
        title={suggesting ? `Propose a change to ${skill.data.name}` : `Edit ${skill.data.name}`}
        description={
          !skill.data.canUse
            ? undefined
            : suggesting
              ? "You cannot change this skill yourself. What you change here goes to a reviewer, and takes effect once it is approved."
              : reviewed
                ? "Changes are reviewed before they take effect. Agents pick up the approved version on their next run."
                : "Saving creates the next version. Agents pick it up on their next run."
        }
      />
      {movedOn ? (
        <Callout
          tone="warning"
          title={`Someone saved version ${skill.data.version} while you were editing`}
          action={
            <Button size="sm" variant="outline" onClick={() => window.location.reload()}>
              Reload
            </Button>
          }
        >
          You started from version {startedFrom.current}. Saving now would be refused so their changes are not
          overwritten. Copy anything you want to keep, then reload.
        </Callout>
      ) : null}
      <RoleGate
        permission="agents:write"
        canManage={skill.data.canUse}
        need="use"
        action={suggesting ? "propose a change to this skill" : "edit this skill"}
      >
        <SkillForm
          skill={skill.data}
          submitLabel={suggesting ? "Propose change" : reviewed ? "Submit for review" : "Save changes"}
          submitting={submitting}
          onSubmit={suggesting ? propose : handleSubmit}
          cancelHref={`/skills/${skillId}`}
          serverIssues={serverIssues}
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
              : "The change waits for a reviewer instead of taking effect now. A reviewer sees your reason and a comparison with the current version."
        }
        onOpenChange={(open) => (open ? null : setProposal(null))}
        submitting={submitting}
        onSubmit={(reason) => void submitProposal(reason)}
      />
    </div>
  );
}
