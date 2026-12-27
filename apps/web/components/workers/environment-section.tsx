import Link from "next/link";
import { Plus, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import { LoadedChoices, LoadError } from "@/components/ui/load-error";
import { suggestName } from "@/lib/env-mapping-meta";
import { brandName, UNSEEN_CONNECTION } from "@/lib/presentation";
import type { useConnections, useEnvMappings } from "@/lib/queries";
import type { InlineMapping } from "@/lib/worker-form";

import { PickList } from "./shared";
import type { WorkerFormApi } from "./worker-form";

/** Credentials the worker injects as environment variables: inline and reusable mappings. */
export function EnvironmentFields({
  form,
  connections: connectionList,
  library,
}: {
  form: WorkerFormApi;
  connections: ReturnType<typeof useConnections>;
  library: ReturnType<typeof useEnvMappings>;
}) {
  const connections = connectionList.data ?? [];
  const { values, set, envRowErrors } = form;
  const { envMappings } = values;
  const setMappings = (update: (current: InlineMapping[]) => InlineMapping[]) =>
    set({ envMappings: update(envMappings) });
  const patchMapping = (index: number, patch: Partial<InlineMapping>) =>
    setMappings((current) => current.map((m, i) => (i === index ? { ...m, ...patch } : m)));

  return (
    <>
      <div className="space-y-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="text-sm font-medium">Inline mappings</p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => {
              const index = envMappings.length;
              setMappings((current) => [...current, { envVar: "", source: "connection", connectionId: "", secretKey: "" }]);
              // The new row's name is the next thing to type.
              window.requestAnimationFrame(() => document.getElementById(`wp-env-${index}-var`)?.focus());
            }}
          >
            <Plus /> Add mapping
          </Button>
        </div>
        {connectionList.isLoadingError ? <LoadError title="Connections could not be loaded" query={connectionList} /> : null}
        {envMappings.length === 0 ? (
          <p className="rounded-lg border border-dashed p-3 text-[13px] text-muted-foreground">
            No inline mappings. Add one to inject a connection&apos;s credential or a stored secret as an environment
            variable.
          </p>
        ) : (
          <ul className="space-y-2">
            {envMappings.map((mapping, index) => {
              const rowErrors = envRowErrors[index] ?? {};
              const chosen = connections.find((c) => c.id === mapping.connectionId);
              const label = mapping.envVar.trim() || `variable ${index + 1}`;
              return (
                <li key={index} className="rounded-lg border bg-card p-3">
                  <div className="grid grid-cols-[minmax(0,1fr)_auto] items-start gap-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1.2fr)_auto]">
                    <Field label="Variable name" htmlFor={`wp-env-${index}-var`} error={rowErrors.envVar}>
                      <Input
                        id={`wp-env-${index}-var`}
                        value={mapping.envVar}
                        onChange={(e) => patchMapping(index, { envVar: e.target.value })}
                        placeholder="For example: GITLAB_TOKEN"
                        autoCapitalize="characters"
                        spellCheck={false}
                        className="font-mono text-base md:text-[13px]"
                      />
                    </Field>
                    <div className="order-3 col-span-2 space-y-1.5 sm:order-2 sm:col-span-1">
                      <span className="block text-[13px] font-medium leading-none" id={`wp-env-${index}-source`}>
                        Value comes from
                      </span>
                      <div className="flex flex-col gap-2">
                        <Segmented
                          label={`Source for ${label}`}
                          value={mapping.source}
                          onChange={(source) => patchMapping(index, { source })}
                          options={[
                            { value: "connection", label: "Connection" },
                            { value: "secret", label: "Secret" },
                          ]}
                          className="self-start"
                        />
                        {mapping.source === "connection" ? (
                          <Select
                            aria-labelledby={`wp-env-${index}-source`}
                            aria-invalid={rowErrors.source ? true : undefined}
                            aria-describedby={rowErrors.source ? `wp-env-${index}-source-error` : undefined}
                            value={mapping.connectionId}
                            onChange={(e) => {
                              const connectionId = e.target.value;
                              const connection = connections.find((c) => c.id === connectionId);
                              // Suggest a name from the connector until the user types one.
                              const envVar =
                                !mapping.envVar.trim() && connection ? suggestName(connection.connectorSlug) : mapping.envVar;
                              patchMapping(index, { connectionId, envVar });
                            }}
                          >
                            <option value="">Choose a connection</option>
                            {mapping.connectionId && !chosen ? (
                              <option value={mapping.connectionId}>{UNSEEN_CONNECTION}</option>
                            ) : null}
                            {connections.map((c) => (
                              <option key={c.id} value={c.id}>
                                {c.name} ({brandName(c.connectorSlug)})
                              </option>
                            ))}
                          </Select>
                        ) : (
                          <Input
                            aria-labelledby={`wp-env-${index}-source`}
                            aria-invalid={rowErrors.source ? true : undefined}
                            aria-describedby={rowErrors.source ? `wp-env-${index}-source-error` : undefined}
                            className="font-mono text-base md:text-[13px]"
                            value={mapping.secretKey}
                            placeholder={mapping.secretRef ? "Stored secret (kept)" : "Key of the stored secret"}
                            spellCheck={false}
                            autoCapitalize="none"
                            onChange={(e) => patchMapping(index, { secretKey: e.target.value })}
                          />
                        )}
                        {rowErrors.source ? (
                          <p id={`wp-env-${index}-source-error`} className="text-[13px] text-destructive" role="alert">
                            {rowErrors.source}
                          </p>
                        ) : mapping.source === "connection" && chosen && chosen.hasCredential === false ? (
                          <p className="text-[13px] text-warning">
                            This connection has no credential, so the variable would be empty.
                          </p>
                        ) : null}
                      </div>
                    </div>
                    <Button
                      type="button"
                      size="icon"
                      variant="ghost"
                      className="order-2 sm:order-3 sm:mt-6"
                      aria-label={`Remove ${label}`}
                      onClick={() => setMappings((current) => current.filter((_, i) => i !== index))}
                    >
                      <X />
                    </Button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
        {form.errors.envMappings && !envRowErrors.some((row) => row.envVar || row.source) ? (
          <p className="text-[13px] text-destructive" role="alert">
            {form.errors.envMappings}
          </p>
        ) : null}
      </div>

      <div className="space-y-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p id="wp-reusable-mappings" className="text-sm font-medium">
            Variable sets
          </p>
          <Link href="/environments" className="inline-flex min-h-8 items-center text-[13px] text-primary hover:underline">
            Manage variable sets
          </Link>
        </div>
        <LoadedChoices what="variable sets" query={library}>
          {!library.data?.length ? (
            <p className="rounded-lg border border-dashed p-3 text-[13px] text-muted-foreground">
              No variable sets yet. Create them under Worker variables and attach them to any worker setup.
            </p>
          ) : (
            <PickList
              label="variable sets"
              idPrefix="wp-envmap"
              selected={values.envMappingIds}
              onChange={(envMappingIds) => set({ envMappingIds })}
              items={library.data.map((mapping) => ({
                id: mapping.id,
                label: mapping.name,
                description: mapping.description || undefined,
              }))}
              empty="No variable sets."
            />
          )}
        </LoadedChoices>
      </div>
    </>
  );
}
