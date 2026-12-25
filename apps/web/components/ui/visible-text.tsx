import { visibleParts } from "@/lib/git-review";

/**
 * Text that someone else wrote and a person reads before a decision. Characters that cannot
 * be seen or that reorder the line are written out as ⟨U+202E⟩, set apart from the text
 * around them and named for a screen reader. The text can be selected like any other.
 */
export function VisibleText({ children }: { children: string }) {
  return visibleParts(children).map((part, index) =>
    part.words ? (
      <span key={index} role="img" aria-label={part.words} className="rounded-sm bg-warning/15 text-foreground">
        {part.text}
      </span>
    ) : (
      part.text
    ),
  );
}
