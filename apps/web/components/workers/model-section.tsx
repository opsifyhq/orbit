import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";

import type { WorkerFormApi } from "./worker-form";

/** The secret a harness-managed provider authenticates with. */
export function AuthSecretField({ form }: { form: WorkerFormApi }) {
  const { harness } = form.values;
  return (
    <Field
      label="Harness auth secret"
      htmlFor="wp-auth"
      optional
      error={form.errors.authSecret}
      hint={
        harness === "mock"
          ? "The Mock harness signs in nowhere, so it needs no secret."
          : "Only for providers signed in through the harness. Leave blank for ORBIT-managed providers; their credentials are injected at runtime. The name must be one the installer allowed."
      }
    >
      <Input
        id="wp-auth"
        className="font-mono text-base md:text-[13px]"
        value={form.values.authSecret}
        spellCheck={false}
        autoCapitalize="none"
        onChange={(event) => form.set({ authSecret: event.target.value })}
        placeholder={harness && harness !== "mock" ? `orbit-${harness}-auth` : undefined}
      />
    </Field>
  );
}
