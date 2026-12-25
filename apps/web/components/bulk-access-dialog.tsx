"use client";

import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { useAccessControlAvailable } from "@/components/access-control-available";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Field } from "@/components/ui/field";
import { Select } from "@/components/ui/select";
import { NO_OWNER_TEAM, bulkAccessChange } from "@/lib/access";
import { listAccessTeams } from "@/lib/access-teams";
import { request } from "@/lib/http";
import { useLicense } from "@/lib/queries";
import { bulkSharingInvalidationKeys } from "@/lib/query-keys";
import { errorMessage } from "@orbit/api-client";

type BulkResult = {
  updated: string[];
  failed: Array<{ id: string; message: string }>;
};

export function BulkAccessDialog({
  open,
  onOpenChange,
  resource,
  ids,
  onDone,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  resource: "agents" | "agent_teams" | "skills" | "connections" | "providers" | "env_mappings" | "worker_profiles";
  ids: string[];
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const license = useLicense();
  const enabled = useAccessControlAvailable().available && Boolean(license.data);
  const teams = useQuery({
    queryKey: ["access-teams"],
    queryFn: listAccessTeams,
    enabled,
  });
  const [visibility, setVisibility] = useState("");
  const [owner, setOwner] = useState("");
  // The dialog stays mounted: a choice for one selection must not wait for the next one.
  useEffect(() => {
    setVisibility("");
    setOwner("");
  }, [open]);
  const change = bulkAccessChange(ids, visibility, owner);

  const save = useMutation({
    mutationFn: () =>
      request<BulkResult>(`/api/v1/sharing/${resource}/bulk`, {
        method: "PATCH",
        body: JSON.stringify(change),
      }),
    onSuccess: (result) => {
      if (result.failed.length) {
        toast.warning(
          `${result.updated.length} updated, ${result.failed.length} failed`,
          { description: result.failed[0]?.message },
        );
      } else {
        toast.success(`${result.updated.length} ${result.updated.length === 1 ? "resource" : "resources"} updated`);
      }
      for (const queryKey of bulkSharingInvalidationKeys(resource, result.updated)) {
        void queryClient.invalidateQueries({ queryKey });
      }
      onOpenChange(false);
      onDone();
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Change access for {ids.length} selected</DialogTitle>
          <DialogDescription>
            What you choose applies to every selected resource; the rest stays as it is.
            Resources you cannot manage are reported and left unchanged.
          </DialogDescription>
        </DialogHeader>
        {!enabled && license.isSuccess ? (
          <p className="rounded-lg border bg-subtle px-3 py-2.5 text-[13px] text-muted-foreground">
            Changing visibility or ownership needs an enterprise license with teams and
            resource permissions; the API refuses every access update without one.
          </p>
        ) : null}
        <Field label="Visibility" htmlFor="bulk-visibility">
          <Select
            id="bulk-visibility"
            value={visibility}
            onChange={(event) => setVisibility(event.target.value)}
          >
            <option value="">Leave unchanged</option>
            <option value="org">Organization</option>
            <option value="team" disabled={!enabled}>Team</option>
            <option value="private" disabled={!enabled}>Private</option>
          </Select>
        </Field>
        <Field label="Owning team" htmlFor="bulk-owner" hint={visibility === "team" ? "Members of this access team get access." : undefined}>
          <Select
            id="bulk-owner"
            value={owner}
            onChange={(event) => setOwner(event.target.value)}
            disabled={!enabled}
          >
            <option value="">Leave unchanged</option>
            <option value={NO_OWNER_TEAM}>No owning team</option>
            {(teams.data ?? []).map((team) => (
              <option key={team.id} value={team.id}>
                {team.name}
              </option>
            ))}
          </Select>
        </Field>
        <DialogFooter>
          {enabled && !change ? (
            <p className="text-[13px] text-muted-foreground sm:mr-auto sm:self-center">
              {visibility === "team" ? "Choose the access team that owns them." : "Nothing chosen yet."}
            </p>
          ) : null}
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button
            onClick={() => save.mutate()}
            loading={save.isPending}
            disabled={!enabled || !change}
          >
            Update access
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
