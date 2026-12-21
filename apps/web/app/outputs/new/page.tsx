"use client";

import { Suspense, useState } from "react";
import { useRouter, useSearchParams } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { ActionNotice } from "@/components/action-notice";
import { OutputForm } from "@/components/outputs/output-form";
import { explainOutputIssue } from "@/lib/output-errors";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { validationDetails } from "@/lib/http";
import { createOutput, type OutputInput } from "@/lib/outputs";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

function NewOutput() {
  const router = useRouter();
  const params = useSearchParams();
  const queryClient = useQueryClient();
  const [submitting, setSubmitting] = useState(false);
  // Start work saves its draft and sends people here with returnTo=work; take them back.
  const returnToWork = params.get("returnTo") === "work";
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  const [saveError, setSaveError] = useState<string | null>(null);

  async function handleSubmit(input: OutputInput) {
    setSubmitting(true);
    setSaveError(null);
    try {
      const created = await createOutput(input);
      await queryClient.invalidateQueries({ queryKey: ["outputs"] });
      toast.success("Notification created");
      router.push(returnToWork ? "/work" : `/outputs/${created.id}`);
    } catch (error) {
      const details = validationDetails(error);
      setServerIssues(details);
      // A refusal about one field is shown at that field. Anything else stays above the form.
      setSaveError(details.length ? null : explainOutputIssue("", errorMessage(error)).message);
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={returnToWork ? { href: "/work", label: "Start work" } : { href: "/outputs", label: "Notifications" }}
        title="New notification"
        description="Send results to Slack, Mattermost, Telegram, email, an S3 bucket or a webhook when a run finishes."
      />
      <RoleGate permission="settings:write" action="create notifications">
        {saveError ? (
          <ActionNotice
            title="The notification was not created"
            onDismiss={() => setSaveError(null)}
            className="mb-5"
          >
            {saveError}
          </ActionNotice>
        ) : null}
        <OutputForm
          initial={{ agentId: params.get("agent") ?? undefined, teamId: params.get("team") ?? undefined }}
          submitLabel="Create notification"
          submitting={submitting}
          onSubmit={handleSubmit}
          cancelHref={returnToWork ? "/work" : "/outputs"}
          serverIssues={serverIssues}
        />
      </RoleGate>
    </div>
  );
}

export default function NewOutputPage() {
  return (
    <Suspense fallback={<Skeleton className="h-96 rounded-xl" />}>
      <NewOutput />
    </Suspense>
  );
}
