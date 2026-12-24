import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

/**
 * A save the API refused. With details the form marks each place that needs fixing, so the
 * message only points there and leaves by itself; without them the message is all there is
 * and stays until it is closed.
 */
export function toastSaveFailure(error: unknown, details: ReadonlyArray<{ message: string }>) {
  if (!details.length) {
    toast.error(errorMessage(error));
    return;
  }
  toast.error(details.length > 1 ? "Not saved. Fix what is marked on this page." : errorMessage(error), {
    duration: 6000,
  });
}
