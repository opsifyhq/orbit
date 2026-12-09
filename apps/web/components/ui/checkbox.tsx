import * as React from "react";
import { cn } from "@/lib/utils";

type CheckboxProps = Omit<React.InputHTMLAttributes<HTMLInputElement>, "type"> & {
  /**
   * Some but not all of a group is selected: drawn as a dash and announced as "mixed".
   * HTML has no attribute for it, so it is set on the element.
   */
  indeterminate?: boolean;
};

/** Native checkbox; the look comes from globals.css so raw inputs match too. */
const Checkbox = React.forwardRef<HTMLInputElement, CheckboxProps>(
  ({ className, indeterminate = false, ...props }, forwardedRef) => {
    const inner = React.useRef<HTMLInputElement | null>(null);
    React.useEffect(() => {
      if (inner.current) inner.current.indeterminate = indeterminate;
    }, [indeterminate]);
    return (
      <input
        ref={(node) => {
          inner.current = node;
          if (typeof forwardedRef === "function") forwardedRef(node);
          else if (forwardedRef) forwardedRef.current = node;
        }}
        type="checkbox"
        className={cn(className)}
        {...props}
      />
    );
  },
);
Checkbox.displayName = "Checkbox";

/** A checkbox with a title and optional explanation, the whole row clickable. */
function CheckboxField({
  title,
  description,
  className,
  ...props
}: Omit<React.InputHTMLAttributes<HTMLInputElement>, "type" | "title"> & {
  title: React.ReactNode;
  description?: React.ReactNode;
}) {
  return (
    <label
      className={cn(
        "flex cursor-pointer items-start gap-3 rounded-lg border bg-card p-3 transition-colors hover:border-muted-foreground/60 has-[:checked]:border-primary/50 has-[:checked]:bg-accent/40 has-[:disabled]:cursor-not-allowed has-[:disabled]:bg-subtle has-[:disabled]:hover:border-border",
        className,
      )}
    >
      <Checkbox className="mt-0.5" {...props} />
      <span className="min-w-0">
        <span className="block text-sm font-medium">{title}</span>
        {description ? (
          <span className="mt-0.5 block text-[13px] text-muted-foreground">{description}</span>
        ) : null}
      </span>
    </label>
  );
}

export { Checkbox, CheckboxField };
