import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { useWorkerAuthSecrets } from "@/lib/queries";

import type { WorkerFormApi } from "./worker-form";

/** "orbit-pi-auth*" reads better as "names starting with orbit-pi-auth". */
function describeAllowed(patterns: string[]): string {
  if (!patterns.length) return "This installation allows no harness auth secrets.";
  const exact = patterns.filter((pattern) => !pattern.endsWith("*"));
  const prefixes = patterns.filter((pattern) => pattern.endsWith("*")).map((pattern) => pattern.slice(0, -1));
  const parts = [
    exact.length ? exact.join(", ") : null,
    prefixes.length ? `names starting with ${prefixes.join(" or ")}` : null,
  ].filter(Boolean);
  return `Allowed here: ${parts.join(", and ")}.`;
}

/** The secret a harness-managed provider authenticates with. Mock signs in nowhere, so it has none. */
export function AuthSecretField({ form }: { form: WorkerFormApi }) {
  const { harness } = form.values;
  const allowed = useWorkerAuthSecrets();
  if (harness === "mock" && !form.values.authSecret) return null;

  // Offer the names that will pass: exact allowlist entries, each prefix on its own, and
  // the ones other profiles already use.
  const suggestions = allowed.data
    ? [
        ...new Set([
          ...allowed.data.inUse,
          ...allowed.data.patterns.map((pattern) => (pattern.endsWith("*") ? pattern.slice(0, -1) : pattern)),
        ]),
      ].filter((name) => name && !name.endsWith("-"))
    : [];
  return (
    <>
    <Field
      label="Harness auth secret"
      htmlFor="wp-auth"
      optional
      error={form.errors.authSecret}
      hint={
        <>
          The secret the harness signs in with, for providers signed in through the harness. Leave blank for
          ORBIT-managed providers; their credentials are injected at runtime.
          {allowed.data ? ` ${describeAllowed(allowed.data.patterns)}` : " The name must be one the installer allowed."}
        </>
      }
    >
      <Input
        id="wp-auth"
        className="font-mono text-base md:text-[13px]"
        value={form.values.authSecret}
        spellCheck={false}
        autoCapitalize="none"
        list={suggestions.length ? "wp-auth-allowed" : undefined}
        onChange={(event) => form.set({ authSecret: event.target.value })}
        placeholder={harness && harness !== "mock" ? `orbit-${harness.replaceAll("_", "-")}-auth` : undefined}
      />
    </Field>
      {/* Outside the Field, which wires a lone control to its label, hint and error. */}
      {suggestions.length ? (
        <datalist id="wp-auth-allowed">
          {suggestions.map((name) => (
            <option key={name} value={name} />
          ))}
        </datalist>
      ) : null}
    </>
  );
}
