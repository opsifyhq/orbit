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

/**
 * The page the errors were about is gone, so they go too. One shown a moment before the
 * change belongs to the step that led here and is kept, or nobody would see it.
 */
export function dismissErrorsOfLastPage() {
  for (const id of shown.takeOlder()) toast.dismiss(id);
}
