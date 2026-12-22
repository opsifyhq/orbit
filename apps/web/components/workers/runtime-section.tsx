import { useState } from "react";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { ChoiceCard } from "@/components/ui/choice-card";
import { Disclosure } from "@/components/ui/disclosure";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Select } from "@/components/ui/select";
import { workerSetupName } from "@/lib/add-worker";
import { brandName } from "@/lib/presentation";
import type { HarnessView } from "@/lib/types";

import type { WorkerFormApi } from "./worker-form";

/** Used until the registry answers, and if it cannot be read. */
const FALLBACK_HARNESSES = ["opencode", "pi", "mock"];

/**
 * The harnesses a worker can run: available or scaffolded, enabled adapters. A profile
 * on a harness that is no longer offered keeps it, so editing never changes it silently.
 */
function harnessOptions(harnesses: HarnessView[] | undefined, current: string): Array<{ kind: string; label: string }> {
  const offered = harnesses
    ? harnesses
        .filter(
          (harness) =>
            harness.implementationStatus !== "planned" && harness.enabled,
        )
        .map((harness) => ({
          kind: harness.kind,
          label:
            harness.implementationStatus === "available"
              ? `${brandName(harness.kind)}${harness.kind === "mock" ? " (for testing)" : ""}`
              : `${brandName(harness.kind)} (${harness.implementationStatus})`,
        }))
    : FALLBACK_HARNESSES.map((kind) => ({ kind, label: brandName(kind) }));
  if (current && !offered.some((option) => option.kind === current)) {
    offered.push({ kind: current, label: `${brandName(current)} (not available)` });
  }
  return offered;
}

/** The secret each harness signs in with by default; Mock needs none. */
const DEFAULT_AUTH_SECRET: Record<string, string> = {
  opencode: "orbit-opencode-auth",
  pi: "orbit-pi-auth",
};

/** Name, harness and target. */
export function BasicsFields({
  form,
  harnesses,
  takenNames,
}: {
  form: WorkerFormApi;
  harnesses: HarnessView[] | undefined;
  /** Names of the other worker setups, so a suggested name is free. Absent when editing. */
  takenNames?: readonly string[];
}) {
  const { values, set, errors } = form;
  return (
    <>
      <Field label="Name" htmlFor="wp-name" error={errors.name}>
        <Input id="wp-name" value={values.name} onChange={(event) => set({ name: event.target.value })} />
      </Field>
      <div className="grid gap-3 sm:grid-cols-2">
        <Field
          label="Harness"
          htmlFor="wp-harness"
          error={errors.harness}
          hint="Changing it resets the image and the harness auth secret to that harness's defaults."
        >
          <Select
            id="wp-harness"
            value={values.harness}
            onChange={(event) => {
              const nextHarness = event.target.value;
              // An empty image lets the API choose the installation's image for this harness.
              // The auth secret follows the harness unless the user typed one of their own:
              // another harness's default would never sign this one in.
              const previousDefault = DEFAULT_AUTH_SECRET[values.harness] ?? "";
              const ownSecret = values.authSecret.trim() && values.authSecret !== previousDefault;
              // A new setup is named after its harness until someone types a name of their own.
              const suggested = values.harness ? workerSetupName(brandName(values.harness), takenNames ?? []) : "";
              const ownName = !takenNames || (values.name.trim() !== "" && values.name !== suggested);
              set({
                ...(ownName || !nextHarness
                  ? {}
                  : { name: workerSetupName(brandName(nextHarness), takenNames ?? []) }),
                harness: nextHarness,
                image: "",
                authSecret:
                  nextHarness === "mock"
                    ? ""
                    : ownSecret
                      ? values.authSecret
                      : (DEFAULT_AUTH_SECRET[nextHarness] ?? ""),
              });
            }}
          >
            <option value="">Choose a harness</option>
            {harnessOptions(harnesses, values.harness).map((option) => (
              <option key={option.kind} value={option.kind}>
                {option.label}
              </option>
            ))}
          </Select>
        </Field>
        <Field label="Target" htmlFor="wp-target" hint="Where the worker runs.">
          <Select
            id="wp-target"
            value={values.target}
            onChange={(event) => {
              const target = event.target.value;
              // Worker pods have no Docker socket, so Kubernetes always runs the process driver.
              set(target === "kubernetes" ? { target, driver: "process" } : { target });
            }}
          >
            <option value="docker">Docker</option>
            <option value="kubernetes">Kubernetes</option>
            <option value="local">Local</option>
          </Select>
        </Field>
      </div>
    </>
  );
}

/** Execution driver and image. The image is rarely changed, so it sits in a disclosure. */
export function ImageFields({ form }: { form: WorkerFormApi }) {
  const { values, set, errors } = form;
  const kubernetes = values.target === "kubernetes";
  return (
    <>
      <Field
        label="Execution driver"
        htmlFor="wp-driver"
        error={errors.driver}
        hint={
          kubernetes
            ? "Kubernetes workers run as a long-lived process: worker pods have no Docker socket."
            : "A long-lived process claims many executions. Docker starts a container for each one and needs the Docker socket inside the worker."
        }
      >
        <Select id="wp-driver" value={values.driver} onChange={(event) => set({ driver: event.target.value })}>
          <option value="process">Process (long-lived worker)</option>
          <option value="docker" disabled={kubernetes && values.driver !== "docker"}>
            Docker (container per execution)
          </option>
        </Select>
      </Field>
      <Disclosure
        title="Image"
        summary={
          <span className="font-mono text-xs">{values.image || "Installation default"}</span>
        }
        defaultOpen={Boolean(values.image) || Boolean(errors.image)}
      >
        <Field
          label="Image"
          htmlFor="wp-image"
          error={errors.image}
          hint="Leave empty to use the installation's worker image for this harness. Override only for a custom image."
        >
          <Input
            id="wp-image"
            className="font-mono text-base md:text-[13px]"
            value={values.image}
            spellCheck={false}
            autoCapitalize="none"
            placeholder="For example: ghcr.io/acme/orbit-worker"
            onChange={(event) => set({ image: event.target.value })}
          />
        </Field>
      </Disclosure>
    </>
  );
}

/**
 * Which image tag the worker runs: the platform's own version (relaunched automatically
 * after an upgrade) or a pinned one. Pinning an old tag says so.
 */
export function VersionFields({
  form,
  platformVersion,
}: {
  form: WorkerFormApi;
  platformVersion: string | undefined;
}) {
  const { values, set } = form;
  const { tag } = values;
  const tagError = form.errors.tag;
  // "Pin a tag" with nothing typed yet is still pinning, so it needs its own state.
  const [pinning, setPinning] = useState(Boolean(tag));
  const outdated = Boolean(platformVersion && tag && tag !== platformVersion);
  return (
    <div className="space-y-2">
      <p id="wp-version-label" className="text-sm font-medium">
        Image version
      </p>
      <div role="radiogroup" aria-labelledby="wp-version-label" className="choice-grid">
        <ChoiceCard
          selected={!pinning}
          onSelect={() => {
            setPinning(false);
            set({ tag: "" });
          }}
          title="Follow the platform"
          description={
            platformVersion
              ? `Runs ${platformVersion} and relaunches automatically after an upgrade.`
              : "Relaunches automatically after an upgrade."
          }
        />
        <ChoiceCard
          selected={pinning}
          onSelect={() => setPinning(true)}
          title="Pin a tag"
          description="Stays on one version until you change it."
        />
      </div>
      {pinning ? (
        <Field
          label="Tag"
          htmlFor="wp-tag"
          error={tagError}
          hint={tag.trim() ? undefined : "Enter the tag to pin. Left empty, the setup follows the platform."}
        >
          <Input
            id="wp-tag"
            className="font-mono text-base md:text-[13px]"
            value={tag}
            spellCheck={false}
            autoCapitalize="none"
            placeholder={platformVersion ?? "0.21.0"}
            onChange={(event) => set({ tag: event.target.value })}
          />
        </Field>
      ) : null}
      {pinning && outdated && !tagError ? (
        <Callout
          tone="warning"
          title="This tag is not the platform's version"
          action={
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={() => {
                setPinning(false);
                set({ tag: "" });
              }}
            >
              Follow the platform
            </Button>
          }
        >
          The platform is on {platformVersion}. A worker on {tag} may not match it.
        </Callout>
      ) : null}
    </div>
  );
}
