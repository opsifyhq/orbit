"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { ChangeReviewSettings } from "@/components/changes/change-review-settings";
import { AutoModeSection } from "@/components/settings/auto-mode-section";
import { SelfLearningSettingsSection } from "@/components/settings/self-learning-settings-section";
import { LearnMore } from "@/components/settings/shared";
import { Card } from "@/components/ui/card";
import { Field } from "@/components/ui/field";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { request } from "@/lib/http";
import { useHarnesses, useMe } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";

/** Installation-wide rules: the default harness and change review. */
export function PoliciesTab() {
  return (
    <div className="space-y-8">
      <DefaultHarnessSection />
      <AutoModeSection />
      <SelfLearningSettingsSection />
      <ChangeReviewSettings />
    </div>
  );
}

function DefaultHarnessSection() {
  const queryClient = useQueryClient();
  const me = useMe();
  const canManage = me.data?.permissions.includes("settings:write") ?? false;
  const harnesses = useHarnesses();
  const settings = useQuery({
    queryKey: ["harness-settings"],
    queryFn: () => request<{ defaultHarness?: string | null }>("/api/v1/settings/harness"),
    enabled: canManage,
  });
  const save = useMutation({
    mutationFn: (defaultHarness: string) =>
      request("/api/v1/settings/harness", {
        method: "PUT",
        body: JSON.stringify({ defaultHarness: defaultHarness || null }),
      }),
    onSuccess: () => {
      toast.success("Default harness updated");
      void queryClient.invalidateQueries({ queryKey: ["harness-settings"] });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
  if (!canManage) return null;

  const runnable = (harnesses.data ?? []).filter(
    (harness) => harness.implementationStatus === "available" && harness.enabled,
  );
  const stored = settings.data?.defaultHarness;
  const storedHarness = (harnesses.data ?? []).find((item) => item.kind === stored);
  const storedCannotRun = Boolean(stored) && !runnable.some((item) => item.kind === stored);

  return (
    <Section
      title="Installation default harness"
      description={
        <>
          Used for runs that don&apos;t name a harness, such as scheduled runs whose trigger has
          none. It applies to the whole installation.{" "}
          <LearnMore doc="guide/harnesses#which-harness-a-run-uses" />
        </>
      }
    >
      <Card className="p-4">
        <Field label="Harness" htmlFor="default-harness" hint="Saved as soon as you choose.">
          <Select
            id="default-harness"
            className="sm:max-w-sm"
            value={stored ?? ""}
            disabled={settings.isLoading || save.isPending}
            onChange={(event) => save.mutate(event.target.value)}
          >
            <option value="">No default (require an explicit choice)</option>
            {runnable.map((harness) => (
              <option key={harness.kind} value={harness.kind}>
                {harness.name}
              </option>
            ))}
            {/* A stored default that can no longer run stays visible, so the select tells the truth. */}
            {storedCannotRun && stored ? (
              <option value={stored} disabled>
                {storedHarness?.name ?? stored} (cannot run)
              </option>
            ) : null}
          </Select>
        </Field>
      </Card>
    </Section>
  );
}
