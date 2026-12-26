"use client";

import { createContext, useContext, useEffect, useState, type ReactNode } from "react";

import { OrganizationVisibilityNote } from "@/components/access-control-available";
import { SectionCard, sectionNeighbours } from "@/components/ui/section-nav";

/** Scroll to a section and focus the field to fix in it, or else its first control. */
export function focusSection(id: string) {
  const node = document.getElementById(`section-${id}`);
  node?.scrollIntoView({ block: "start" });
  // A selector list matches in document order, so the invalid field is asked for first.
  const invalid = node?.querySelector<HTMLElement>("[aria-invalid=true]");
  const target =
    invalid ??
    node?.querySelector<HTMLElement>(
      "[role=radio][aria-checked=true], input:not([type=hidden]):not(:disabled), textarea, select",
    );
  target?.focus({ preventScroll: true });
  invalid?.scrollIntoView({ block: "center" });
}

/**
 * Which section of a long editor is on screen. The URL hash remembers it, so a reload or a
 * shared link opens the same one. `go` also moves the focus there; `setActive` does not.
 */
export function useFormSection<Id extends string>(
  initial: Id,
  /** The section a hash names, old names included. Null: the editor listens to the hash itself. */
  fromHash: ((hash: string) => Id | null) | null,
  /** Called before a section opens, by link or by `go`. */
  onOpen?: (id: Id) => void,
) {
  const [active, setActive] = useState<Id>(initial);
  const [focusRequest, setFocusRequest] = useState(0);
  useEffect(() => {
    if (!fromHash) return;
    const sync = () => {
      const id = fromHash(window.location.hash.replace(/^#/, ""));
      if (!id) return;
      onOpen?.(id);
      setActive(id);
    };
    sync();
    window.addEventListener("hashchange", sync);
    return () => window.removeEventListener("hashchange", sync);
    // Registered once: both callbacks only use constants and state setters.
  }, []);
  useEffect(() => {
    if (focusRequest) focusSection(active);
  }, [focusRequest, active]);
  function go(id: Id) {
    onOpen?.(id);
    setActive(id);
    setFocusRequest((count) => count + 1);
    window.history.replaceState(null, "", `#${id}`);
  }
  return { active, setActive, go };
}

interface Sections<Id extends string> {
  active: Id;
  go: (id: Id) => void;
  /** The sections this form has. Access control is left out when nothing can be chosen in it. */
  order: Id[];
  titles: Record<Id, string>;
  /** Access control is not a step: the last section says who can see the item (phones). */
  accessNote: boolean;
}

const SectionsContext = createContext<Sections<string> | null>(null);

/** Tells the `FormSection`s inside which one is on screen. */
export function FormSections<Id extends string>({ children, ...sections }: Sections<Id> & { children: ReactNode }) {
  return (
    <SectionsContext.Provider value={sections as unknown as Sections<string>}>{children}</SectionsContext.Provider>
  );
}

/** One section of the form: a titled card that ends with Back and Next. */
export function FormSection({
  id,
  description,
  keepMounted,
  children,
}: {
  id: string;
  description: string;
  /** Hide instead of unmounting, for a section whose own state Save still reads. */
  keepMounted?: boolean;
  children: ReactNode;
}) {
  const sections = useContext(SectionsContext);
  if (!sections) return null;
  const { active, go, order, titles, accessNote } = sections;
  return (
    <SectionCard
      id={id}
      active={active}
      title={titles[id]}
      description={description}
      onGo={go}
      keepMounted={keepMounted}
      {...sectionNeighbours(order, titles, id)}
    >
      {children}
      {accessNote && order[order.length - 1] === id ? <OrganizationVisibilityNote className="lg:hidden" /> : null}
    </SectionCard>
  );
}
