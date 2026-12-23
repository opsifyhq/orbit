"use client";

import { useEffect, useState } from "react";
import { usePathname } from "next/navigation";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Toaster } from "sonner";
import { PwaRegister } from "@/components/pwa-register";
import { ConfirmProvider } from "@/components/ui/confirm";
import { isPermanentClientError } from "@/lib/http";
import { dismissErrorsOfLastPage } from "@/lib/lasting-errors";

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
  // An error is about the page it was raised on: it does not follow someone to the next one.
  const pathname = usePathname();
  useEffect(() => dismissErrorsOfLastPage(), [pathname]);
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
