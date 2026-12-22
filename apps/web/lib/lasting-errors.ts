import { toast } from "sonner";

/**
 * An error stays on screen until it is closed: it asks for something, and a message that
 * leaves on its own is easily missed. The same text replaces itself, so a repeated failure
 * does not fill the screen. Set once here, for every `toast.error` in the app.
 */
const show = toast.error;
toast.error = (message, options) =>
  show(message, {
    duration: Infinity,
    ...(typeof message === "string" ? { id: `error:${message}` } : {}),
    ...options,
  });
