"use client";

import { useState } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Toaster } from "sonner";
import { PwaRegister } from "@/components/pwa-register";
import { ConfirmProvider } from "@/components/ui/confirm";
import { isPermanentClientError } from "@/lib/http";
import "@/lib/lasting-errors";

export function Providers({ children }: { children: React.ReactNode }) {
  const [client] = useState(
    () =>
      new QueryClient({
        defaultOptions: {
          queries: {
            // One retry for transient failures; 4xx (except 408/429) fail the same way again.
            retry: (failureCount, error) => !isPermanentClientError(error) && failureCount < 1,
            refetchOnWindowFocus: false,
            staleTime: 10_000,
          },
        },
      }),
  );
  return (
    <QueryClientProvider client={client}>
      <ConfirmProvider>{children}</ConfirmProvider>
      <Toaster
        position="bottom-right"
        offset={20}
        // Above the bottom bar and the save bar of a long form: an error stays until it is closed.
        mobileOffset={{ bottom: 132 }}
        toastOptions={{
          classNames: {
            toast:
              "!rounded-lg !border !border-border !bg-popover !text-foreground !shadow-overlay !font-sans !text-sm",
            description: "!text-muted-foreground",
          },
        }}
        closeButton
      />
      <PwaRegister />
    </QueryClientProvider>
  );
}
