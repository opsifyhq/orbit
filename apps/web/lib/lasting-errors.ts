import { toast } from "sonner";

/**
 * An error stays on screen until it is closed: it asks for something, and a message that
 * leaves on its own is easily missed. The same text replaces itself, so a repeated failure
 * does not fill the screen, and a later success clears what is no longer true. Set once
 * here, for every toast in the app.
 */
const shown = new Set<string | number>();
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
  for (const id of shown) toast.dismiss(id);
  shown.clear();
  return succeed(message, options);
};
