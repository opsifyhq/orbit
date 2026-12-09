import { CheckboxField } from "@/components/ui/checkbox";
import { REQUIRABLE_TOOLS, toggleRequirement } from "@/lib/worker-tools";

/**
 * Command-line tools an agent or skill needs on its worker (ADR 0018). Only a worker that
 * reported every one of them claims the run.
 */
export function RequiredToolsPicker({
  value,
  onChange,
  idPrefix,
}: {
  value: readonly string[];
  onChange: (next: string[]) => void;
  idPrefix: string;
}) {
  const unknown = value.filter((slug) => !REQUIRABLE_TOOLS.some((tool) => tool.slug === slug));
  return (
    <div className="space-y-2">
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
        {REQUIRABLE_TOOLS.map((tool) => (
          <CheckboxField
            key={tool.slug}
            id={`${idPrefix}-${tool.slug}`}
            className="p-2.5"
            checked={value.includes(tool.slug)}
            onChange={(event) => onChange(toggleRequirement(value, tool.slug, event.target.checked))}
            title={<span className="break-words">{tool.label}</span>}
          />
        ))}
      </div>
      {unknown.length ? (
        <p className="text-[13px] text-destructive">
          Not a tool workers report: {unknown.join(", ")}.{" "}
          <button
            type="button"
            className="font-medium underline underline-offset-2"
            onClick={() => onChange(value.filter((slug) => !unknown.includes(slug)))}
          >
            Remove
          </button>
        </p>
      ) : null}
    </div>
  );
}
