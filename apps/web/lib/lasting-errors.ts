import { toast } from "sonner";

import { createShownErrors } from "./shown-errors";

/**
 * An error stays on screen until it is closed: it asks for something, and a message that
 * leaves on its own is easily missed. The same text replaces itself, so a repeated failure
 * does not fill the screen, and a later success clears what is no longer true. Set once
 * here, for every toast in the app.
 */
const shown = createShownErrors();
const show = toast.error;
toast.error = (message, options) => {
  const id = show(message, {
    duration: Infinity,
    ...(typeof message === "string" ? { id: `error:${message}` } : {}),
    ...options,
  });
  shown.add(id);
  return id;
};

const succeed = toast.success;
toast.success = (message, options) => {
  for (const id of shown.takeAll()) toast.dismiss(id);
  return succeed(message, options);
};

/** Long enough to read one message. */
const READ_MS = 6000;

/**
 * The page the errors were about is gone, so they go too. One shown a moment before the
 * change may belong to the step that led here: it stays long enough to read, unless the new
 * page raises it again.
 */
export function dismissErrorsOfLastPage() {
  for (const id of shown.takeOlder()) toast.dismiss(id);
  const justShown = shown.takeAll();
  if (justShown.length === 0) return;
  setTimeout(() => {
    for (const id of justShown) if (!shown.has(id)) toast.dismiss(id);
  }, READ_MS);
}
