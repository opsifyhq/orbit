"use client";

import { useId } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { useConfirm } from "@/components/ui/confirm";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { hasFullAuthority } from "@/lib/access";
import { request } from "@/lib/http";
import { useMe } from "@/lib/queries";

import { DocLink } from "./doc-link";

type AccessSettings = { teamIsolation: boolean };

export const accessSettingsQueryKey = ["access-settings"] as const;

/** Read the stored team-isolation switch; shared with the visibility explainer. */
export function useAccessSettings() {
  return useQuery({
    queryKey: accessSettingsQueryKey,
    queryFn: () => request<AccessSettings>("/api/v1/settings/access"),
  });
}

/**
 * The organization-wide "Strict team isolation" switch. It never shows a value it has not
 * loaded, asks before changing either way (the change applies to everyone at once), and
 * flips only once the API has saved it.
 */
export function TeamIsolation() {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const me = useMe();
  const policy = useAccessSettings();
  const labelId = useId();
  const descriptionId = useId();

  const save = useMutation({
    mutationFn: (teamIsolation: boolean) =>
      request<AccessSettings>("/api/v1/settings/access", {
        method: "PUT",
        body: JSON.stringify({ teamIsolation }),
      }),
    onSuccess: (saved) => {
      queryClient.setQueryData(accessSettingsQueryKey, saved);
      toast.success(saved.teamIsolation ? "Strict team isolation turned on" : "Strict team isolation turned off");
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  // The API asks for every permission (an Owner, or a custom role with all of them).
  const mayChange = me.data ? hasFullAuthority(me.data.permissions) : false;

  async function requestChange(next: boolean) {
    const ok = await confirm(
      next
        ? {
            title: "Turn on strict team isolation?",
            description:
              "People who are not owners or admins will see only resources they own or their access teams own. Resources an access team shares with the organization disappear for everyone outside that team. This applies immediately.",
            confirmLabel: "Turn on isolation",
          }
        : {
            title: "Turn off strict team isolation?",
            description:
              "Every resource shared with the organization becomes visible to everyone in it again, whichever access team owns it. Private and team-only resources stay as they are. This applies immediately.",
            confirmLabel: "Turn off isolation",
            destructive: true,
          },
    );
    if (ok) save.mutate(next);
  }

  return (
    <Section
      title="Strict team isolation"
      description={
        <>
          Keeps each access team&apos;s resources to that team, even when they are shared with the
          organization. <DocLink doc="guide/access-teams" />
        </>
      }
    >
      {policy.isError ? (
        <Callout
          tone="danger"
          title="Could not load the isolation setting"
          action={
            <Button variant="outline" size="sm" loading={policy.isFetching} onClick={() => void policy.refetch()}>
              Try again
            </Button>
          }
        >
          {errorMessage(policy.error)} Its current state is unknown, so it cannot be changed here.
        </Callout>
      ) : !policy.data ? (
        <Card className="flex items-center justify-between gap-4 p-4" aria-busy="true">
          <div className="min-w-0 flex-1 space-y-2">
            <Skeleton className="h-4 w-48" />
            <Skeleton className="h-3.5 w-full max-w-md" />
          </div>
          <Skeleton className="h-6 w-11 rounded-full" />
        </Card>
      ) : (
        <Card className="flex items-start justify-between gap-4 p-4">
          <div className="min-w-0">
            <p id={labelId} className="text-sm font-medium">
              {policy.data.teamIsolation ? "On" : "Off"}
              <span className="font-normal text-muted-foreground">
                {policy.data.teamIsolation
                  ? ": people see only resources they own or their access teams own, plus organization-wide resources no access team owns"
                  : ": resources shared with the organization are visible to everyone"}
              </span>
            </p>
            <p id={descriptionId} className="mt-1 text-[13px] text-muted-foreground">
              Owners and admins always see everything. Applies as soon as you confirm a change.
              {me.data && !mayChange ? " Only an Owner can change it." : ""}
            </p>
          </div>
          {/* The switch is 36x20; the label around it makes a 44px target. */}
          <label className="-m-3 flex h-11 min-w-11 shrink-0 cursor-pointer items-center justify-center p-3 has-[:disabled]:cursor-not-allowed">
            <Switch
              aria-label="Strict team isolation"
              aria-describedby={descriptionId}
              checked={policy.data.teamIsolation}
              disabled={!mayChange || save.isPending}
              onCheckedChange={(checked) => void requestChange(checked)}
            />
          </label>
        </Card>
      )}
    </Section>
  );
}
