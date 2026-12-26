"use client";

import { useState } from "react";
import { useParams, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { ActionNotice } from "@/components/action-notice";
import { OutputForm } from "@/components/outputs/output-form";
import { explainOutputIssue } from "@/lib/output-errors";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { LoadFailure } from "@/components/load-failure";
import { validationDetails } from "@/lib/http";
import { updateOutput, type OutputInput } from "@/lib/outputs";
import { useOutputs } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";
import { useEditStart } from "@/lib/use-edit-start";

export default function EditOutputPage() {
  const params = useParams<{ id: string }>();
  // Keyed by id: moving from one edit page to another (the command palette does this
  // without a full navigation) must start a fresh editor, never carry the previous
  // object's form state or starting version into a save on this one.
  return <EditOutputEditor key={params.id} outputId={params.id} />;
}

function EditOutputEditor({ outputId }: { outputId: string }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const outputs = useOutputs();
  const output = outputs.data?.find((item) => item.id === outputId);
  const startedFrom = useEditStart(output?.updatedAt);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  const [saveError, setSaveError] = useState<string | null>(null);

  if (outputs.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!output) {
    return (
      <LoadFailure
        noun="notification"
        error={outputs.error}
        // The list loaded without it: deleted, or not visible to this caller.
        status={outputs.isSuccess ? 404 : undefined}
        back={{ href: "/outputs", label: "Back to notifications" }}
        onRetry={() => void outputs.refetch()}
        retrying={outputs.isFetching}
      />
    );
  }

  async function handleSubmit(input: OutputInput) {
    setSubmitting(true);
    setSaveError(null);
    try {
      await updateOutput(outputId, { ...input, expectedUpdatedAt: startedFrom.current ?? undefined });
      await queryClient.invalidateQueries({ queryKey: ["outputs"] });
      startedFrom.current = null;
      toast.success("Notification saved");
      router.push(`/outputs/${outputId}`);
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
        back={{ href: `/outputs/${outputId}`, label: output.name }}
        title={`Edit ${output.name}`}
        description="Changes apply to runs that finish after you save."
      />
      <RoleGate permission="settings:write" action="edit notifications">
        {saveError ? (
          <ActionNotice
            title="The notification was not saved"
            onDismiss={() => setSaveError(null)}
            className="mb-5"
          >
            {saveError}
          </ActionNotice>
        ) : null}
        <OutputForm
          output={output}
          submitLabel="Save changes"
          submitting={submitting}
          onSubmit={handleSubmit}
          cancelHref={`/outputs/${outputId}`}
          serverIssues={serverIssues}
        />
      </RoleGate>
    </div>
  );
}
