"use client";

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { request } from "@/lib/http";

/** Save the installation's default harness; an empty string clears it. */
export function saveDefaultHarness(defaultHarness: string): Promise<unknown> {
  return request("/api/v1/settings/harness", {
    method: "PUT",
    body: JSON.stringify({ defaultHarness: defaultHarness || null }),
  });
}

/**
 * Saves the installation's default harness; an empty string clears it. Settings and the
 * Overview's one-click proposal share it, so both refresh every screen that reads the default.
 */
export function useSaveDefaultHarness() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: saveDefaultHarness,
    onSuccess: () => {
      toast.success("Default harness updated");
      void queryClient.invalidateQueries({ queryKey: ["harness-settings"] });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });
}
