"use client";

import { useState } from "react";
import { useParams, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { OutputForm } from "@/components/outputs/output-form";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { LoadFailure } from "@/components/load-failure";
import { validationDetails } from "@/lib/http";
import { updateOutput, type OutputInput } from "@/lib/outputs";
import { useOutputs } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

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
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);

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
    try {
      await updateOutput(outputId, input);
      await queryClient.invalidateQueries({ queryKey: ["outputs"] });
      toast.success("Notification saved");
      router.push(`/outputs/${outputId}`);
    } catch (error) {
      setServerIssues(validationDetails(error));
      toast.error(errorMessage(error));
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
