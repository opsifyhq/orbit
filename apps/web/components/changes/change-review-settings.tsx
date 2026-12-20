"use client";

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { LearnMore } from "@/components/settings/shared";
import { Card } from "@/components/ui/card";
import { CheckboxField } from "@/components/ui/checkbox";
import { Field } from "@/components/ui/field";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { api } from "@/lib/api";
import { changeKeys, useChangeReview } from "@/lib/changes";
import { unwrap, useMe } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import { hasPermission } from "@/lib/access";

const MODE_HINT: Record<string, string> = {
  off: "Changes save directly. Anyone who can edit agents or skills may still propose a change for review.",
  api_tokens:
    "Changes made with an API token (automation, MCP clients, scripts) must be approved by a person. Changes in the web app save directly.",
  all: "Every change to an agent's configuration or a skill must be approved, including changes made in the web app.",
};

/**
 * The organization's change review policy (#86). Owners change it; everyone may read it,
 * because the editors need to know whether a save becomes a proposal.
 */
export function ChangeReviewSettings() {
  const queryClient = useQueryClient();
  const me = useMe();
  const canManage = hasPermission(me.data?.permissions, "settings:write");
  const review = useChangeReview();
  const save = useMutation({
    mutationFn: async (next: { mode: string; requireDifferentReviewer: boolean }) =>
      unwrap(await api.PUT("/api/v1/settings/change-review", { body: next })),
    onSuccess: (data) => {
      toast.success("Change review updated");
      queryClient.setQueryData(changeKeys.review, data);
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const mode = review.data?.mode ?? "off";
  const different = review.data?.requireDifferentReviewer ?? true;

  return (
    <Section
      title="Change review"
      description={
        <>
          Whether changes to agent configurations and skills need approval before they take
          effect. Approvers need the permission to decide approvals.{" "}
          <LearnMore doc="guide/change-review" />
        </>
      }
    >
      {review.isLoading ? (
        <Skeleton className="h-32 rounded-xl" />
      ) : (
        <Card className="space-y-4 p-4">
          <Field label="Require review for" htmlFor="change-review-mode" hint={MODE_HINT[mode]}>
            <Select
              id="change-review-mode"
              className="sm:max-w-sm"
              value={mode}
              disabled={!canManage || save.isPending}
              onChange={(event) =>
                save.mutate({ mode: event.target.value, requireDifferentReviewer: different })
              }
            >
              <option value="off">Nothing (off)</option>
              <option value="api_tokens">Changes made with API tokens</option>
              <option value="all">All changes</option>
            </Select>
          </Field>
          <CheckboxField
            title="A different person must approve"
            description="The author of a change cannot approve it. A change made with a token counts as its owner's."
            checked={different}
            disabled={!canManage || save.isPending}
            onChange={(event) => save.mutate({ mode, requireDifferentReviewer: event.target.checked })}
          />
          {!canManage ? (
            <p className="text-[13px] text-muted-foreground">Only owners change this.</p>
          ) : null}
        </Card>
      )}
    </Section>
  );
}
