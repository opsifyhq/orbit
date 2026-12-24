import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Segmented } from "@/components/ui/segmented";
import { Select } from "@/components/ui/select";
import {
  convertAmount,
  joinQuantity,
  matchingPreset,
  QUANTITY_UNITS,
  RESOURCE_PRESETS,
  splitQuantity,
  type QuantityKind,
  type ResourceValues,
} from "@/lib/worker-profile-validation";

import type { WorkerFormApi } from "./worker-form";

const UNIT_LABEL: Record<QuantityKind, Record<string, string>> = {
  cpu: { m: "millicores", "": "cores" },
  memory: { Mi: "MiB", Gi: "GiB", "": "bytes" },
};

/** An amount and its unit. The unit picker converts the amount when it divides evenly. */
function QuantityInput({
  id,
  label,
  kind,
  value,
  invalid,
  onChange,
}: {
  id: string;
  /** The field's label, so each unit picker has a name of its own. */
  label: string;
  kind: QuantityKind;
  value: string;
  invalid: boolean;
  onChange: (value: string) => void;
}) {
  const split = splitQuantity(value, kind);
  const amount = split.amount;
  // An empty field starts in the unit people usually type.
  const unit = value.trim() ? split.unit : kind === "memory" ? "Mi" : "";
  const units = QUANTITY_UNITS[kind].includes(unit) ? QUANTITY_UNITS[kind] : [...QUANTITY_UNITS[kind], unit];
  return (
    <div className="flex gap-2">
      <Input
        id={id}
        inputMode={kind === "cpu" ? "decimal" : "numeric"}
        className="min-w-0 flex-1 tabular"
        value={amount}
        placeholder="Default"
        aria-invalid={invalid ? true : undefined}
        aria-describedby={`${id}-message`}
        onChange={(event) => onChange(joinQuantity(event.target.value, unit))}
      />
      <Select
        aria-label={`${label} unit`}
        className="w-[7.5rem] shrink-0"
        value={unit}
        onChange={(event) => onChange(joinQuantity(convertAmount(amount, unit, event.target.value, kind), event.target.value))}
      >
        {units.map((option) => (
          <option key={option} value={option}>
            {UNIT_LABEL[kind][option] ?? option}
          </option>
        ))}
      </Select>
    </div>
  );
}

const FIELDS: Array<{ key: keyof ResourceValues; label: string; kind: QuantityKind; hint?: string }> = [
  { key: "cpuRequest", label: "CPU request", kind: "cpu", hint: "Reserved for the worker." },
  { key: "cpuLimit", label: "CPU limit", kind: "cpu", hint: "The most it may use." },
  { key: "memoryRequest", label: "Memory request", kind: "memory", hint: "Reserved for the worker." },
  { key: "memoryLimit", label: "Memory limit", kind: "memory", hint: "Above this the worker is stopped." },
  { key: "workspaceSize", label: "Workspace size", kind: "memory", hint: "Scratch space for checkouts and files." },
];

/** CPU, memory and workspace requests and limits for the worker container. */
export function ResourceFields({ form }: { form: WorkerFormApi }) {
  const { values, set, errors } = form;
  const preset = matchingPreset(values) ?? "custom";
  return (
    <div className="space-y-4">
      <div className="space-y-1.5">
        <p id="wp-size-label" className="text-sm font-medium">
          Size
        </p>
        <Segmented
          label="Size"
          value={preset}
          onChange={(id) => {
            const chosen = RESOURCE_PRESETS.find((item) => item.id === id);
            if (chosen) set(chosen.values);
          }}
          options={[
            ...RESOURCE_PRESETS.map((item) => ({ value: item.id, label: item.label })),
            { value: "custom", label: "Custom" },
          ]}
        />
        <p className="text-[13px] text-muted-foreground">
          A starting point; change any value below. Empty uses the installation&apos;s default.
        </p>
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        {FIELDS.map((field) => (
          <Field
            key={field.key}
            label={field.label}
            htmlFor={`wp-${field.key}`}
            error={errors[field.key]}
            hint={field.hint}
            messageId={`wp-${field.key}-message`}
          >
            <QuantityInput
              id={`wp-${field.key}`}
              label={field.label}
              kind={field.kind}
              value={values[field.key]}
              invalid={Boolean(errors[field.key])}
              onChange={(value) => set({ [field.key]: value } as Partial<ResourceValues>)}
            />
          </Field>
        ))}
      </div>
      {values.target === "kubernetes" ? (
        <Field
          label="Replicas"
          htmlFor="wp-replicas"
          error={errors.replicas}
          hint="Fixed number of worker pods in a long-lived Kubernetes launch (1–20). Single-execution Jobs always run one."
          messageId="wp-replicas-message"
        >
          <Input
            id="wp-replicas"
            type="number"
            inputMode="numeric"
            min={1}
            max={20}
            value={values.replicas}
            aria-invalid={errors.replicas ? true : undefined}
            aria-describedby="wp-replicas-message"
            onChange={(event) => set({ replicas: event.target.value })}
          />
        </Field>
      ) : null}
    </div>
  );
}
