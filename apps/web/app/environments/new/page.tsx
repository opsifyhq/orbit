"use client";

import { Suspense, useState } from "react";
import { useRouter, useSearchParams } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { type CommitAccess } from "@/components/resource-access-fields";
import type { NewItemAccess } from "@/lib/resource-save";
import { EnvironmentForm, type EnvironmentInput } from "@/components/environments/environment-form";
import { LoadFailure } from "@/components/load-failure";
import { PageHeader } from "@/components/ui/page-header";
import { Skeleton } from "@/components/ui/skeleton";
import { createEnvMapping, useEnvMapping } from "@/lib/env-mappings";
import { validationDetails } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { RoleGate } from "@/components/role-gate";

function NewEnvironment() {
  const router = useRouter();
  const params = useSearchParams();
  const queryClient = useQueryClient();
  const duplicateId = params.get("duplicate") ?? "";
  const source = useEnvMapping(duplicateId);
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);

  async function handleSubmit(input: EnvironmentInput, _commitAccess: CommitAccess, access?: NewItemAccess) {
    setSubmitting(true);
    try {
      const created = await createEnvMapping(input, access);
      await queryClient.invalidateQueries({ queryKey: ["env-mappings"] });
      toast.success("Variable set created");
      router.push(`/environments/${created.id}`);
    } catch (error) {
      setServerIssues(validationDetails(error));
      toast.error(errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  if (duplicateId && !source.data && !source.isLoading) {
    return (
      <LoadFailure
        noun="variable set"
        error={source.error}
        // The list loaded without it: deleted, or not visible to this person.
        status={source.isSuccess ? 404 : undefined}
        back={{ href: "/environments", label: "Back to worker variables" }}
        onRetry={() => void source.refetch()}
        retrying={source.isFetching}
      />
    );
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={{ href: "/environments", label: "Worker variables" }}
        title={source.data ? `Duplicate ${source.data.name}` : "New variable set"}
        description="A named set of variables you can attach to any number of worker setups."
      />
      {duplicateId && source.isLoading ? (
        <Skeleton className="h-96 rounded-xl" />
      ) : (
        <RoleGate permission="settings:write" action="create worker variables">
          <EnvironmentForm
            // Remount once the source arrives, so the copy starts from it.
            key={source.data?.id ?? "new"}
            copyOf={source.data}
            submitLabel="Create variable set"
            submitting={submitting}
            onSubmit={handleSubmit}
            cancelHref="/environments"
            serverIssues={serverIssues}
          />
        </RoleGate>
      )}
    </div>
  );
}

export default function NewEnvironmentPage() {
  return (
    <Suspense fallback={<Skeleton className="h-96 rounded-xl" />}>
      <NewEnvironment />
    </Suspense>
  );
}
