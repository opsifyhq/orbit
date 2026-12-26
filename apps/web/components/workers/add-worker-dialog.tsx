"use client";

import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { CheckboxField } from "@/components/ui/checkbox";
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
import { FALLBACK_HARNESSES, harnessLogin, setupFor, workerSetupName, type WorkerTarget } from "@/lib/add-worker";
import { saveDefaultHarness } from "@/lib/default-harness";
import { launchWorkerProfile } from "@/lib/launcher";
import { brandName } from "@/lib/presentation";
import { queryKeys, useDefaultHarness, useEnvMappings, useHarnesses } from "@/lib/queries";
import { createWorkerSetup } from "@/lib/start-worker";
import type { WorkerProfile } from "@/lib/types";
import { launchErrorParts } from "@/lib/worker-launches";
import { errorMessage } from "@orbit/api-client";

import { HarnessLoginNote } from "./harness-login-note";
import { LaunchError } from "./launch-error";
import { targetLabel } from "./shared";

const TARGETS: WorkerTarget[] = ["docker", "kubernetes", "local"];

/**
 * Add a worker in one step: choose a harness, everything else is defaulted. With a
 * launcher ORBIT starts the worker; without one the setup is created and the command to
 * run is shown. A setup that is there already is used, unless another one is asked for. The
 * harness chosen here also becomes the default when there is none, so no run has to ask
 * for it again. The full form stays behind "Advanced setup".
 */
export function AddWorkerDialog({
  open,
  onOpenChange,
  profiles,
  defaultTarget,
  initialHarness,
  onlineSetups,
  launcher,
  onShowCommand,
  onAdvanced,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  profiles: readonly WorkerProfile[];
  /** Where this installation's workers run already. */
  defaultTarget: WorkerTarget;
  /** Chosen already, by the link that opened the dialog. */
  initialHarness?: string;
  /** The setups that have a worker online now. */
  onlineSetups: ReadonlySet<string>;
  /** Whether ORBIT can start workers itself. Undefined while that is not known yet. */
  launcher: boolean | undefined;
  /** Open the command for a setup, to start its worker by hand. */
  onShowCommand: (profile: WorkerProfile) => void;
  /** Open the full form with what was chosen here. */
  onAdvanced: (choice: { harness?: string; target: WorkerTarget }) => void;
}) {
  const queryClient = useQueryClient();
  const harnesses = useHarnesses();
  const variableSets = useEnvMappings();
  // The link to Worker variables opens a new tab, so the choice made here is kept; lists
  // do not reload on focus by default.
  const reloadVariableSets = variableSets.refetch;
  useEffect(() => {
    const reload = () => void reloadVariableSets();
    window.addEventListener("focus", reload);
    return () => window.removeEventListener("focus", reload);
  }, [reloadVariableSets]);
  const [harness, setHarness] = useState("");
  const [target, setTarget] = useState<WorkerTarget>(defaultTarget);
  const [variableSetId, setVariableSetId] = useState("");
  // Null until the person changes it: then the suggestion below decides.
  const [asDefault, setAsDefault] = useState<boolean | null>(null);
  // "Set up another one", although a setup for this harness exists.
  const [another, setAnother] = useState(false);
  const { defaultHarness, known: defaultKnown } = useDefaultHarness();
  const [busy, setBusy] = useState(false);
  const [missing, setMissing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** A setup that was created but whose worker ORBIT could not start. */
  const [notStarted, setNotStarted] = useState<{ profile: WorkerProfile; message: string } | null>(null);

  // Each opening starts clean, with the target this installation uses now.
  useEffect(() => {
    if (!open) return;
    setHarness(initialHarness ?? "");
    setTarget(defaultTarget);
    setAsDefault(null);
    setAnother(false);
    setVariableSetId("");
    setMissing(false);
    setError(null);
    setNotStarted(null);
  }, [open]);

  const offered = harnesses.data
    ? harnesses.data
        .filter((item) => item.implementationStatus === "available" && item.enabled)
        .map((item) => item.kind)
    : FALLBACK_HARNESSES;
  // With one harness to choose there is nothing to ask.
  const only = harnesses.data && offered.length === 1 ? offered[0] : "";
  useEffect(() => {
    if (open && only) setHarness((current) => current || only);
  }, [open, only]);
  const login = harnessLogin(harness);
  const name = harness
    ? workerSetupName(
        brandName(harness),
        profiles.map((profile) => profile.name),
      )
    : "";
  const byHand = launcher === false;
  const existing = harness && !another ? setupFor(profiles, harness, target) : undefined;
  const existingOnline = Boolean(existing && onlineSetups.has(existing.id));
  // Asked once, here: with no default yet, or with the simulating one, the harness of this
  // worker is what an agent without its own should use.
  const offersDefault =
    defaultKnown && Boolean(harness) && harness !== defaultHarness && (!defaultHarness || defaultHarness === "mock");
  const makesDefault = offersDefault && (asDefault ?? true);

  async function submit() {
    if (!harness) {
      setMissing(true);
      return;
    }
    setBusy(true);
    setError(null);
    let profile: WorkerProfile;
    try {
      profile =
        existing ??
        (await createWorkerSetup({
          name,
          harness,
          target,
          envMappingIds: variableSetId ? [variableSetId] : [],
        }));
      if (makesDefault) {
        await saveDefaultHarness(harness);
        void queryClient.invalidateQueries({ queryKey: ["harness-settings"] });
      }
    } catch (failure) {
      setError(errorMessage(failure));
      setBusy(false);
      return;
    } finally {
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerProfiles });
    }
    if (byHand) {
      setBusy(false);
      onOpenChange(false);
      onShowCommand(profile);
      return;
    }
    try {
      await launchWorkerProfile(profile.id);
      toast.success(`${profile.name} is starting`);
      onOpenChange(false);
    } catch (failure) {
      // The setup exists now. Say so here, where it stays on screen, with the way on.
      setNotStarted({ profile, message: errorMessage(failure) });
    } finally {
      setBusy(false);
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
    }
  }

  return (
    <Dialog open={open} onOpenChange={(next) => (busy ? undefined : onOpenChange(next))}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle>Add a worker</DialogTitle>
          <DialogDescription>
            Choose the harness the worker runs. ORBIT fills in the rest: the image for this
            installation, all agents, and the usual CPU and memory.
          </DialogDescription>
        </DialogHeader>
        {notStarted ? (
          <div className="space-y-4">
            <Callout tone="danger" title="The worker setup is there, but ORBIT could not start the worker">
              <LaunchError error={notStarted.message} />
              <p className="mt-1">
                {notStarted.profile.name} is in the list. Start its worker by hand with the command, or{" "}
                {launchErrorParts(notStarted.message).launcherUnreachable
                  ? "try Launch again from the list once the launcher answers."
                  : "check where it runs in the setup and launch it again from the list."}
              </p>
            </Callout>
            <DialogFooter>
              <Button variant="outline" onClick={() => onOpenChange(false)}>
                Close
              </Button>
              <Button
                onClick={() => {
                  onOpenChange(false);
                  onShowCommand(notStarted.profile);
                }}
              >
                Show the command
              </Button>
            </DialogFooter>
          </div>
        ) : (
          <form
            className="space-y-4"
            onSubmit={(event) => {
              event.preventDefault();
              void submit();
            }}
          >
            {byHand ? (
              <Callout tone="info" title="You start this worker yourself">
                No worker launcher is set up on this installation, so ORBIT cannot start workers. You get a
                command to run on the machine that should do the work.
              </Callout>
            ) : null}
            <div className="grid gap-3 sm:grid-cols-2">
              <Field label="Harness" error={missing && !harness ? "Choose a harness" : undefined}>
                <Select
                  value={harness}
                  onChange={(event) => {
                    setHarness(event.target.value);
                    setVariableSetId("");
                    setMissing(false);
                  }}
                >
                  <option value="">Choose a harness</option>
                  {offered.map((kind) => (
                    <option key={kind} value={kind}>
                      {brandName(kind)}
                    </option>
                  ))}
                </Select>
              </Field>
              <Field label="Runs on" hint="Where this installation starts or runs workers now, unless you change it.">
                <Select value={target} onChange={(event) => setTarget(event.target.value as WorkerTarget)}>
                  {TARGETS.map((value) => (
                    <option key={value} value={value}>
                      {targetLabel(value)}
                    </option>
                  ))}
                </Select>
              </Field>
            </div>
            {existing ? (
              <Callout
                tone="info"
                title={`${existing.name} is set up already`}
                action={
                  <Button type="button" size="sm" variant="outline" onClick={() => setAnother(true)}>
                    Set up another
                  </Button>
                }
              >
                {existingOnline
                  ? "Its worker is online. Start one more from the same setup when there is more work than it can take."
                  : "Its worker is not online yet. Start it from that setup; a second setup is not needed."}
              </Callout>
            ) : harness ? (
              <p className="break-words text-[13px] text-muted-foreground">
                The worker setup is saved as <span className="font-medium text-foreground">{name}</span>.
              </p>
            ) : null}
            {harness ? <HarnessLoginNote harness={harness} target={target} /> : null}
            {login?.variableSet && !existing ? (
              <Field
                label="Variable set with the login"
                optional
                hint={
                  variableSets.data?.length ? (
                    "The worker gets these worker variables when it starts."
                  ) : (
                    <>
                      There is no variable set yet.{" "}
                      <a
                        href="/environments/new"
                        target="_blank"
                        rel="noreferrer"
                        className="font-medium text-foreground underline underline-offset-2"
                      >
                        Create one
                      </a>{" "}
                      in a new tab and choose it here, or this worker cannot sign in.
                    </>
                  )
                }
              >
                <Select value={variableSetId} onChange={(event) => setVariableSetId(event.target.value)}>
                  <option value="">None</option>
                  {(variableSets.data ?? []).map((set) => (
                    <option key={set.id} value={set.id}>
                      {set.name}
                    </option>
                  ))}
                </Select>
              </Field>
            ) : null}
            {offersDefault ? (
              <CheckboxField
                checked={makesDefault}
                onChange={(event) => setAsDefault(event.target.checked)}
                title={`Use ${brandName(harness)} for every agent that has no harness of its own`}
                description={
                  defaultHarness
                    ? `The default harness is ${brandName(defaultHarness)} now, which only simulates runs.`
                    : "Nobody has to choose a harness per run then. Change it any time under Settings, General."
                }
              />
            ) : null}
            {error ? (
              <Callout tone="danger" title="That did not work">
                {error}
              </Callout>
            ) : null}
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                disabled={busy}
                onClick={() => {
                  onOpenChange(false);
                  onAdvanced({ harness: harness || undefined, target });
                }}
              >
                Advanced setup
              </Button>
              <Button type="submit" loading={busy}>
                {byHand ? (existing ? "Show the command" : "Create and show the command") : "Start worker"}
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
