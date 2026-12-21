"use client";

import { useMutation } from "@tanstack/react-query";
import { useEffect } from "react";
import { Copy, KeyRound } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { BOOTSTRAP_MODE_LABEL, bootstrapModes } from "@/lib/add-worker";
import { api } from "@/lib/api";
import { copyText } from "@/lib/browser";
import { unwrap } from "@/lib/queries";
import type { WorkerBootstrap, WorkerProfile } from "@/lib/types";
import { errorMessage } from "@orbit/api-client";

import { HarnessLoginNote } from "./harness-login-note";
import { targetLabel } from "./shared";

/** The command for starting a worker from a setup by hand, for the setup's own target. */
export function BootstrapDialog({
  profile,
  onClose,
}: {
  profile: WorkerProfile | null;
  onClose: () => void;
}) {
  // Generating issues a new worker token, so it happens on an explicit click, never on
  // open or refetch. Existing tokens (launched or bootstrapped workers) stay valid.
  const bootstrap = useMutation<WorkerBootstrap>({
    mutationFn: async () =>
      unwrap(
        await api.POST("/api/v1/worker-profiles/{profile_id}/bootstrap", {
          params: { path: { profile_id: profile!.id } },
        }),
      ),
  });
  const { reset } = bootstrap;
  // Output belongs to one profile: clear it when the dialog closes or switches profile.
  useEffect(() => reset(), [profile?.id, reset]);

  // Only what fits the setup's target: a Kubernetes setup does not lead with `docker run`.
  const modes = bootstrapModes(profile?.target).map((value) => ({ value, label: BOOTSTRAP_MODE_LABEL[value] }));

  async function copy(value: string) {
    if (await copyText(value)) toast.success("Copied");
    else toast.error("Copy unavailable");
  }

  return (
    <Dialog open={Boolean(profile)} onOpenChange={(next) => !next && onClose()}>
      <DialogContent
        className="max-w-3xl"
        // Enter on open must not issue a token: focus starts on the dialog, not the button.
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          (event.currentTarget as HTMLElement | null)?.focus();
        }}
        tabIndex={-1}
      >
        <DialogHeader>
          <DialogTitle className="break-words">Start {profile?.name} by hand</DialogTitle>
          <DialogDescription>
            {profile?.target === "kubernetes"
              ? "A Kubernetes manifest for this worker setup."
              : `A Docker command and a Compose file for this worker setup, which runs on ${targetLabel(profile?.target ?? "docker")}.`}{" "}
            It sets the setup, a worker token and the address of this installation for you. Check that the
            address reaches ORBIT from the machine that runs the worker.
          </DialogDescription>
        </DialogHeader>
        {bootstrap.isIdle ? (
          <div className="space-y-3">
            {profile ? <HarnessLoginNote harness={profile.harnessKind} target={profile.target} /> : null}
            <p className="text-[13px] text-muted-foreground">
              Showing the command issues a new worker token for this setup and shows it
              once: closing this dialog discards it. Workers that are already running keep
              their tokens.
            </p>
            <Button onClick={() => bootstrap.mutate()}>
              <KeyRound /> Show the command
            </Button>
          </div>
        ) : bootstrap.isPending ? (
          <Skeleton className="h-64" />
        ) : bootstrap.data ? (
          <Tabs defaultValue={modes[0].value} className="min-w-0">
            <Callout tone="warning" title="This command contains a worker token" className="mb-4">
              Treat it like a password. Copy it now; it is not shown again. Revoke a token under
              Live workers once its worker has connected.
            </Callout>
            {modes.length > 1 ? (
              <TabsList>
                {modes.map((mode) => (
                  <TabsTrigger key={mode.value} value={mode.value}>
                    {mode.label}
                  </TabsTrigger>
                ))}
              </TabsList>
            ) : null}
            {modes.map((mode) => (
              <TabsContent key={mode.value} value={mode.value} className="mt-4">
                <div className="relative">
                  <Button
                    size="sm"
                    variant="outline"
                    className="absolute right-2 top-2 z-10"
                    onClick={() => void copy(bootstrap.data![mode.value])}
                  >
                    <Copy /> Copy {mode.label}
                  </Button>
                  <pre
                    className="code-block max-h-[50vh] max-w-full overflow-auto pr-4 pt-12"
                    tabIndex={0}
                    aria-label={`${mode.label} command`}
                  >
                    {bootstrap.data[mode.value]}
                  </pre>
                </div>
              </TabsContent>
            ))}
            {bootstrap.data.notes.length ? (
              <ul className="mt-4 list-inside list-disc space-y-1 break-words text-[13px] text-muted-foreground">
                {bootstrap.data.notes.map((note) => (
                  <li key={note}>{note}</li>
                ))}
              </ul>
            ) : null}
          </Tabs>
        ) : (
          <Callout tone="danger" title="The command could not be made">
            {errorMessage(bootstrap.error)}
          </Callout>
        )}
      </DialogContent>
    </Dialog>
  );
}
