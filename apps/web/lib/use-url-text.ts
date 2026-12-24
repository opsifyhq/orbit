"use client";

import { useEffect, useRef, useState } from "react";

/**
 * A search box whose text also lives in the address. The box answers each keystroke; the
 * address follows shortly after, without the spaces around the text. A change that comes from
 * elsewhere (the Back button, a link to the same page) replaces what is in the box.
 *
 * `settle` is for a change of the address that is written at once, such as a status filter:
 * it cancels the delayed write and gives the text to write along. Otherwise the delayed write
 * would put the filters of before back. `settle("")` also empties the box.
 */
export function useUrlText(
  value: string,
  write: (text: string) => void,
): [text: string, setText: (text: string) => void, settle: (next?: string) => string] {
  const [text, setText] = useState(value);
  const timer = useRef<number>(undefined);
  // What the address holds, or will hold once our own write has arrived.
  const written = useRef(value);
  const latestWrite = useRef(write);
  latestWrite.current = write;

  useEffect(() => {
    // Our own write arriving back, after more was typed, must not undo the typing.
    if (value === written.current) return;
    written.current = value;
    setText(value);
  }, [value]);

  useEffect(() => {
    const next = text.trim();
    if (next === written.current) return;
    timer.current = window.setTimeout(() => {
      written.current = next;
      latestWrite.current(next);
    }, 250);
    return () => window.clearTimeout(timer.current);
  }, [text]);

  function settle(next = text) {
    window.clearTimeout(timer.current);
    written.current = next.trim();
    setText(next);
    return written.current;
  }

  return [text, setText, settle];
}
