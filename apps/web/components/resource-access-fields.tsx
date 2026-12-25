"use client";

import { forwardRef, useEffect, useId, useImperativeHandle, useState } from "react";
import Link from "next/link";
import { Lock } from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { useAccessControlAvailable } from "@/components/access-control-available";
import { useCan } from "@/components/role-gate";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Field } from "@/components/ui/field";
import { LoadError } from "@/components/ui/load-error";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { ACCESS_ROUTES, visibilityLabel } from "@/lib/access";
import { listAccessTeams } from "@/lib/access-teams";
import { request } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { useLicense } from "@/lib/queries";
import type { NewItemAccess } from "@/lib/resource-save";
import { sharingInvalidationKeys } from "@/lib/query-keys";

type Sharing = { visibility: string; ownerTeamId?: string | null };

const VISIBILITY_OPTIONS = [
  { value: "org", title: "Organization", description: "Everyone in the organization." },
  { value: "team", title: "Team", description: "Members of the access team that owns it." },
  { value: "private", title: "Private", description: "Only you and admins." },
] as const;

export type ResourceAccessHandle = {
  /** Flush pending access edits of an existing resource. */
  save: (resourceId?: string) => Promise<boolean>;
  /** Why the pending edits cannot be saved yet, to ask before the resource itself is saved. */
  problem: () => string | null;
  /** The access chosen for a resource that does not exist yet; undefined when none was chosen. */
  forNewItem: () => NewItemAccess | undefined;
};

/**
 * The parent commits this only after its own save succeeded. It resolves to false when the
 * access change was refused (the access fields already showed why); the page must then
 * keep the user on the form or send them to the edit page, never report a full success.
 */
export type CommitAccess = (resourceId?: string) => Promise<boolean>;
/**
 * An edit page saves the resource and then calls `commitAccess`. A create page sends
 * `newItemAccess` with its create request instead, so the new resource is never visible to
 * others first; it makes no second request.
 */
export type ResourceSubmit<T> = (
  value: T,
  commitAccess: CommitAccess,
  newItemAccess?: NewItemAccess,
) => Promise<void> | void;

/**
 * What a form hands its page on submit. Reads the handle now: leaving during the save
 * empties the ref, and the choice would be lost without a word. Null when the choice is
 * incomplete: it said why, and nothing is saved with other access than was chosen.
 */
export function accessForSubmit(
  handle: ResourceAccessHandle | null,
): [CommitAccess, NewItemAccess | undefined] | null {
  const problem = handle?.problem();
  if (problem) {
    toast.error(problem);
    return null;
  }
  return [async (id?: string) => (await handle?.save(id)) ?? true, handle?.forNewItem()];
}

type ResourceAccessProps = {
  resource: string;
  resourceId?: string;
  /** Lets the surrounding form count access edits as unsaved changes. */
  onDirtyChange?: (dirty: boolean) => void;
  /** Inside a dialog that already titles it: no frame and no heading of its own. */
  bare?: boolean;
};

/**
 * Who can see and use a shareable resource. Lives in the resource's form. The access of an
 * existing resource is stored separately from it: the Save access button commits it
 * explicitly, and a parent form commits pending edits only after the resource itself was
 * saved. The access of a new resource goes with its create request (`forNewItem`).
 */
export const ResourceAccessFields = forwardRef<ResourceAccessHandle, ResourceAccessProps>(
  function ResourceAccessFields({ resource, resourceId, onDirtyChange, bare = false }, ref) {
  const queryClient = useQueryClient();
  const labelId = useId();
  const teamFieldId = useId();
  const license = useLicense();
  // Changing who can see a resource is an installation setting. A role without it reads
  // the current access and is never asked to choose one it cannot save.
  const canShare = useCan("settings:write");
  // Team access is an enterprise feature: without it the sharing API refuses.
  const { available: enabled, loading: licenseLoading } = useAccessControlAvailable();
  const [visibility, setVisibility] = useState("org");
  const [teamId, setTeamId] = useState("");
  const [draftDirty, setDraftDirty] = useState(false);
  const teams = useQuery({
    queryKey: ["access-teams"],
    queryFn: listAccessTeams,
    enabled,
  });
  // Strict team isolation (Access → Policy) makes the owning team decide who can see a
  // resource, whatever its visibility. Shares its cache with the policy page.
  const policy = useQuery({
    queryKey: ["access-settings"],
    queryFn: () => request<{ teamIsolation: boolean }>("/api/v1/settings/access"),
    enabled,
  });
  const sharing = useQuery({
    queryKey: ["sharing", resource, resourceId],
    queryFn: () => request<Sharing>(`/api/v1/sharing/${resource}/${resourceId}`),
    enabled: enabled && Boolean(resourceId),
  });

  useEffect(() => {
    if (sharing.data) {
      setVisibility(sharing.data.visibility);
      setTeamId(sharing.data.ownerTeamId ?? "");
    }
  }, [sharing.data]);

  const changed = resourceId
    ? sharing.data !== undefined &&
      (sharing.data.visibility !== visibility || (sharing.data.ownerTeamId ?? "") !== teamId)
    : draftDirty;

  useEffect(() => {
    onDirtyChange?.(changed);
  }, [changed, onDirtyChange]);

  const pending = enabled && canShare.allowed && changed && !licenseLoading;
  const problem = pending && visibility === "team" && !teamId ? "Choose the access team that owns this resource" : null;

  /** One place for both the explicit button and the parent form's deferred commit. */
  async function commit(id = resourceId): Promise<boolean> {
    if (!pending || !id) return true;
    if (problem) {
      toast.error(problem);
      return false;
    }
    try {
      await request<void>(`/api/v1/sharing/${resource}/${id}`, {
        method: "PATCH",
        body: JSON.stringify({ visibility, ownerTeamId: teamId || null }),
      });
      toast.success("Access updated");
      setDraftDirty(false);
      onDirtyChange?.(false);
      for (const queryKey of sharingInvalidationKeys(resource, id)) {
        void queryClient.invalidateQueries({ queryKey });
      }
      return true;
    } catch (error) {
      toast.error(`Access could not be updated: ${errorMessage(error)}`);
      return false;
    }
  }

  useImperativeHandle(
    ref,
    () => ({
      save: (id?: string) => commit(id),
      problem: () => problem,
      forNewItem: () =>
        pending && !resourceId ? { visibility, ...(teamId ? { ownerTeamId: teamId } : {}) } : undefined,
    }),
    [commit, problem, pending, resourceId, visibility, teamId],
  );

  if (!license.data) {
    return license.isError ? <LoadError title="The license could not be loaded" query={license} /> : null;
  }

  if (!enabled) {
    return (
      <div className="flex gap-2.5 rounded-lg border bg-subtle px-3 py-2.5 text-[13px] text-muted-foreground">
        <Lock aria-hidden className="mt-0.5 h-3.5 w-3.5 shrink-0" />
        <p>
          <span className="font-medium text-foreground">Access</span> · Visible to the whole
          organization. Team and private access need an enterprise license with teams and resource
          permissions.
        </p>
      </div>
    );
  }

  // Until the stored access is known there is nothing to show, and nothing to choose: a choice
  // is compared with it on save and would be dropped.
  const known = !resourceId || Boolean(sharing.data);
  const ownerTeam = (teams.data ?? []).find((team) => team.id === teamId);
  if (!canShare.allowed) {
    if (canShare.loading) return null;
    return (
      <div className="flex gap-2.5 rounded-lg border bg-subtle px-3 py-2.5 text-[13px] text-muted-foreground">
        <Lock aria-hidden className="mt-0.5 h-3.5 w-3.5 shrink-0" />
        <p className="min-w-0">
          <span className="font-medium text-foreground">Access</span> ·{" "}
          {known ? `${visibilityLabel(visibility)}${ownerTeam ? `, ${ownerTeam.name}` : ""}. ` : ""}
          {canShare.reason("change who can see this")}
        </p>
      </div>
    );
  }
  const isolated = Boolean(policy.data?.teamIsolation && ownerTeam);

  return (
    <div className={bare ? "space-y-3" : "space-y-3 rounded-lg border p-3 sm:p-4"}>
      <div className={bare ? "sr-only" : undefined}>
        <p id={labelId} className="text-sm font-medium">
          Access
        </p>
        <p className="mt-0.5 text-[13px] text-muted-foreground">
          Who can see and use this. Organization admins always can.
        </p>
      </div>
      {!known ? (
        sharing.isError ? (
          <LoadError title="The current access could not be loaded" query={sharing} />
        ) : (
          <Skeleton className="h-16" />
        )
      ) : (
        <>
          <div role="radiogroup" aria-labelledby={labelId} className="choice-grid choice-grid-3">
            {VISIBILITY_OPTIONS.map((option) => (
              <ChoiceCard
                key={option.value}
                selected={visibility === option.value}
                onSelect={() => {
                  setVisibility(option.value);
                  setDraftDirty(true);
                }}
                title={option.title}
                description={option.description}
              />
            ))}
          </div>
          <Field
            label="Owning access team"
            htmlFor={teamFieldId}
            hint={
              visibility === "team"
                ? "Members of this access team get access."
                : "Optional. Managers of the owning access team can manage it."
            }
          >
            <Select
              id={teamFieldId}
              value={teamId}
              onChange={(event) => {
                setTeamId(event.target.value);
                setDraftDirty(true);
              }}
            >
              <option value="">{visibility === "team" ? "Select an access team" : "No owning access team"}</option>
              {(teams.data ?? []).map((team) => (
                <option key={team.id} value={team.id}>
                  {team.name}
                </option>
              ))}
            </Select>
          </Field>
          {isolated && visibility !== "team" ? (
            <Callout tone="neutral">
              Strict team isolation is on, so only members of {ownerTeam?.name} and admins can see
              this. Choose No owning access team to share it with everyone, or turn isolation off in{" "}
              <Link href={ACCESS_ROUTES.policy} className="font-medium text-foreground underline underline-offset-2">
                Access → Policy
              </Link>
              .
            </Callout>
          ) : null}
          <div className="flex flex-wrap items-center gap-3 empty:hidden">
            {/* A resource that does not exist yet has nothing to save on its own. */}
            {resourceId ? (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => void commit()}
                disabled={!changed || (visibility === "team" && !teamId)}
              >
                Save access
              </Button>
            ) : null}
            {visibility === "team" && !teamId ? (
              <span className="text-[13px] text-muted-foreground">Choose the access team that owns it.</span>
            ) : resourceId ? (
              <span className="text-[13px] text-muted-foreground">
                {changed ? "Access is saved separately from the rest of this form." : "Saved."}
              </span>
            ) : null}
          </div>
        </>
      )}
    </div>
  );
});
