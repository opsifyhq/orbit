"use client";

import * as React from "react";

const FADE = 28;

/** Selector for the chosen item inside a strip: a `Segmented` radio or a Radix tab. */
const ACTIVE = '[aria-checked="true"], [data-state="active"], [aria-current="page"]';

/**
 * A horizontally scrolling strip (segmented control, tab bar) that shows when it hides
 * something: each edge fades only while there is more to scroll that way, and the chosen
 * item is kept in view when it changes or the strip is resized.
 *
 * Returns a ref for the scrolling element and a style holding the edge mask. The element
 * must be positioned (`relative`) so item offsets are measured from it.
 */
export function useScrollAffordance<T extends HTMLElement>() {
  const ref = React.useRef<T | null>(null);
  const [edges, setEdges] = React.useState({ start: false, end: false });

  React.useEffect(() => {
    const node = ref.current;
    if (!node) return;

    const measure = () => {
      const max = node.scrollWidth - node.clientWidth;
      const start = max > 1 && node.scrollLeft > 1;
      const end = max > 1 && node.scrollLeft < max - 1;
      setEdges((prev) => (prev.start === start && prev.end === end ? prev : { start, end }));
    };

    // Move the strip itself, never the page: scrollIntoView would also scroll ancestors.
    const reveal = (smooth: boolean) => {
      const active = node.querySelector<HTMLElement>(ACTIVE);
      if (!active || node.scrollWidth <= node.clientWidth) return;
      // The strip is `relative`, so offsetLeft is measured from its own edge.
      const left = active.offsetLeft;
      const right = left + active.offsetWidth;
      let target: number | null = null;
      if (left < node.scrollLeft + FADE) target = left - FADE;
      else if (right > node.scrollLeft + node.clientWidth - FADE) target = right - node.clientWidth + FADE;
      if (target === null) return;
      const reduce = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
      node.scrollTo({ left: Math.max(0, target), behavior: smooth && !reduce ? "smooth" : "auto" });
    };

    reveal(false);
    measure();

    const resize = new ResizeObserver(() => {
      reveal(false);
      measure();
    });
    resize.observe(node);
    const mutation = new MutationObserver(() => {
      reveal(true);
      measure();
    });
    mutation.observe(node, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["aria-checked", "data-state", "aria-current"],
    });
    node.addEventListener("scroll", measure, { passive: true });
    return () => {
      resize.disconnect();
      mutation.disconnect();
      node.removeEventListener("scroll", measure);
    };
  }, []);

  const mask =
    edges.start || edges.end
      ? `linear-gradient(to right, ${edges.start ? "transparent" : "#000"}, #000 ${FADE}px, #000 calc(100% - ${FADE}px), ${edges.end ? "transparent" : "#000"})`
      : undefined;
  const style: React.CSSProperties | undefined = mask ? { maskImage: mask, WebkitMaskImage: mask } : undefined;

  return { ref, style };
}

/** Points a forwarded ref and a local ref at the same node. */
export function mergeRefs<T>(...refs: Array<React.Ref<T> | undefined>): React.RefCallback<T> {
  return (node) => {
    for (const ref of refs) {
      if (typeof ref === "function") ref(node);
      else if (ref) (ref as React.MutableRefObject<T | null>).current = node;
    }
  };
}
