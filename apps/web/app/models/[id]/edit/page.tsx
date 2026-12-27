"use client";

import { useState } from "react";
import { useParams, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { ProviderForm } from "@/components/providers/provider-form";
import { LoadFailure } from "@/components/load-failure";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { validationDetails } from "@/lib/http";
import type { ProviderDraft } from "@/lib/provider-meta";
import { updateProvider, useProvider } from "@/lib/providers";
import { queryKeys } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";
import { useEditStart } from "@/lib/use-edit-start";

export default function EditProviderPage() {
  const params = useParams<{ id: string }>();
  // Keyed by id: moving from one edit page to another (the command palette does this
  // without a full navigation) must start a fresh editor, never carry the previous
  // object's form state or starting version into a save on this one.
  return <EditProviderEditor key={params.id} providerId={params.id} />;
}

function EditProviderEditor({ providerId }: { providerId: string }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const provider = useProvider(providerId);
  const startedFrom = useEditStart(provider.data?.updatedAt);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);

  if (provider.isLoading) {
    return (
      <div className="space-y-6" aria-busy>
        <div className="space-y-2">
          <Skeleton className="h-5 w-32" />
          <Skeleton className="h-9 w-72 max-w-full" />
        </div>
        <div className="grid gap-6 lg:grid-cols-[15rem_minmax(0,1fr)]">
          <Skeleton className="hidden h-72 rounded-xl lg:block" />
          <Skeleton className="h-96 max-w-3xl rounded-xl" />
        </div>
      </div>
    );
  }
  if (!provider.data) {
    return (
      <LoadFailure
        noun="provider"
        error={provider.error}
        back={{ href: "/models", label: "Back to model providers" }}
        onRetry={() => void provider.refetch()}
        retrying={provider.isFetching}
      />
    );
  }
  const data = provider.data;

  async function handleSubmit(draft: ProviderDraft, commitAccess: CommitAccess) {
    setSubmitting(true);
    try {
      await updateProvider(data, draft, startedFrom.current);
      const accessSaved = await commitAccess();
      await queryClient.invalidateQueries({ queryKey: queryKeys.providers });
      startedFrom.current = null;
      const outcome = resourceSaveOutcome({
        saved: "Provider saved",
        href: `/models/${providerId}`,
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
        back={{ href: `/models/${providerId}`, label: data.name }}
        title={`Edit ${data.name}`}
        description="Changes apply to every agent and agent team that uses this provider from their next run."
      />
      <RoleGate permission="providers:write" canManage={data.canManage} action="edit this model provider">
        <ProviderForm
          provider={data}
          submitLabel="Save changes"
          submitting={submitting}
          onSubmit={handleSubmit}
          cancelHref={`/models/${providerId}`}
          serverIssues={serverIssues}
        />
      </RoleGate>
    </div>
  );
}
