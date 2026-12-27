"use client";

import { useState } from "react";
import { useParams, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { EnvironmentForm, type EnvironmentInput } from "@/components/environments/environment-form";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { LoadFailure } from "@/components/load-failure";
import { updateEnvMapping, useEnvMapping } from "@/lib/env-mappings";
import { validationDetails } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";
import { useEditStart } from "@/lib/use-edit-start";

export default function EditEnvironmentPage() {
  const params = useParams<{ id: string }>();
  // Keyed by id: moving from one edit page to another (the command palette does this
  // without a full navigation) must start a fresh editor, never carry the previous
  // object's form state or starting version into a save on this one.
  return <EditEnvironmentEditor key={params.id} id={params.id} />;
}

function EditEnvironmentEditor({ id }: { id: string }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const mapping = useEnvMapping(id);
  const startedFrom = useEditStart(mapping.data?.updatedAt);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);

  if (mapping.isLoading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-96 rounded-xl" />
      </div>
    );
  }
  if (!mapping.data) {
    return (
      <LoadFailure
        noun="variable set"
        error={mapping.error}
        // The list loaded without it: deleted, or not visible to this caller.
        status={mapping.isSuccess ? 404 : undefined}
        back={{ href: "/environments", label: "Back to worker variables" }}
        onRetry={() => void mapping.refetch()}
        retrying={mapping.isFetching}
      />
    );
  }
  const data = mapping.data;

  async function handleSubmit(input: EnvironmentInput, commitAccess: CommitAccess) {
    setSubmitting(true);
    try {
      await updateEnvMapping(id, { ...input, expectedUpdatedAt: startedFrom.current ?? undefined });
      const accessSaved = await commitAccess();
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["env-mappings"] }),
        queryClient.invalidateQueries({ queryKey: ["worker-profile-env-mappings"] }),
      ]);
      startedFrom.current = null;
      const outcome = resourceSaveOutcome({
        saved: "Variable set saved",
        href: `/environments/${id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (outcome.href) router.push(outcome.href);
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
        back={{ href: `/environments/${id}`, label: data.name }}
        title={`Edit ${data.name}`}
        description="Workers pick up changes the next time they start."
      />
      <RoleGate permission="settings:write" canManage={data.canManage} action="edit this variable set">
        <EnvironmentForm
          mapping={data}
          submitLabel="Save changes"
          submitting={submitting}
          onSubmit={handleSubmit}
          cancelHref={`/environments/${id}`}
          serverIssues={serverIssues}
        />
      </RoleGate>
    </div>
  );
}
