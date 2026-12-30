"use client";

import { useEffect, useRef } from "react";
import { usePathname, useRouter } from "next/navigation";

import { CloudOff, Loader2, RefreshCw } from "lucide-react";

import { Button } from "@/components/ui/button";
import { EmptyState } from "@/components/ui/empty-state";
import { isNoAccessError, isSessionError } from "@/lib/http";
import { errorMessage } from "@orbit/api-client";
import { rememberNoAccessReason } from "@/lib/no-access";
import { BackToSetup } from "@/components/dashboard/back-to-setup";
import { AreaTabs } from "@/components/shell/area-tabs";
import { BrandLockup } from "@/components/shell/brand";
import { CommandPaletteProvider } from "@/components/shell/command-palette";
import { MobileHeader, MobileTabBar } from "@/components/shell/mobile-nav";
import { pageLabel } from "@/components/shell/nav";
import { Sidebar } from "@/components/shell/sidebar";
import { getAccessToken, setAccessToken } from "@/lib/api";
import { shellReads } from "@/lib/navigation";
import { useDashboardCounters, useMe, useMeta, useWorkers } from "@/lib/queries";
import { currentLocationPath, loginPathFor } from "@/lib/safe-redirect";

function isPublicPath(pathname: string) {
  return (
    pathname.startsWith("/login") ||
    pathname.startsWith("/auth/") ||
    pathname.startsWith("/no-access")
  );
}

/**
 * The message of a query's last failure while it still has no data, or null. It stays
 * set across refetches (which clear `error`) and clears as soon as data arrives.
 */
function useLastFailure(
  query: { data: unknown; error: unknown; isError: boolean },
  counts: (error: unknown) => boolean,
  enabled = true,
): string | null {
  const last = useRef<string | null>(null);
  if (query.data !== undefined) last.current = null;
  else if (query.isError) last.current = counts(query.error) ? errorMessage(query.error) : null;
  return enabled ? last.current : null;
}

export function AppShell({ children }: { children: React.ReactNode }) {
  const pathname = usePathname() || "/";
  const router = useRouter();
  const meta = useMeta();
  const publicPath = isPublicPath(pathname);

  // Public pages (login/callback) have no token yet. Querying /me there caches a 401,
  // which the shell then reuses after the callback redirect and clears the fresh token.
  const me = useMe(!publicPath);
  useEffect(() => {
    // A 403 means the identity is valid but the user has no ORBIT role. Show the
    // dedicated explanation instead of bouncing to login (which loops forever).
    // Check this before the auth-mode guard so it works even without meta (dev mode
    // or a failed /meta call), and only on protected pages so login stays reachable.
    if (!publicPath && isNoAccessError(me.error)) {
      rememberNoAccessReason(errorMessage(me.error));
      router.replace("/no-access");
      return;
    }
    const auth = (meta.data?.auth ?? {}) as { mode?: string };
    if (auth.mode !== "oidc" || publicPath) return;
    const login = loginPathFor(currentLocationPath());
    if (!getAccessToken()) {
      router.replace(login);
    } else if (isSessionError(me.error)) {
      // 401 (expired or foreign token): the session is over. A 403 is handled above;
      // other failures (5xx, network) keep the token and show a retry state below.
      setAccessToken(null);
      router.replace(login);
    }
  }, [meta.data?.auth, me.error, pathname, publicPath, router]);

  const authMode = (meta.data?.auth ?? {}) as { mode?: string };
  // A query with no data goes back to "pending" on every refetch, and each refetch here
  // is started by the shell mounting again. Remember the last failure, so a server that
  // stays down shows one steady message instead of a spinner that never ends.
  const metaDown = useLastFailure(meta, (error) => !isSessionError(error) && !isNoAccessError(error));
  const meDown = useLastFailure(
    me,
    (error) => !isSessionError(error) && !isNoAccessError(error),
    authMode.mode === "oidc" && !publicPath,
  );
  // A failed /meta is shown ahead of a failed /me: without meta there is no auth mode
  // to interpret the me result, and retrying meta recovers both.
  const unavailable = metaDown
    ? { message: metaDown, retrying: meta.isFetching, retry: () => void meta.refetch() }
    : meDown
      ? { message: meDown, retrying: me.isFetching, retry: () => void me.refetch() }
      : null;
  // Keep asking while the server is away, so the page comes back without a click.
  const retryUnavailable = unavailable?.retry;
  const isUnavailable = Boolean(unavailable);
  const retryRef = useRef(retryUnavailable);
  retryRef.current = retryUnavailable;
  useEffect(() => {
    if (!isUnavailable) return;
    const timer = window.setInterval(() => retryRef.current?.(), 5000);
    return () => window.clearInterval(timer);
  }, [isUnavailable]);

  const label = pageLabel(pathname);
  // Pages outside the navigation (an unknown path, for one) are just "ORBIT".
  const title = publicPath ? "Sign in · ORBIT" : label === "ORBIT" ? "ORBIT" : `${label} · ORBIT`;
  const hasToken = Boolean(getAccessToken());

  // Don't render the signed-in chrome while OIDC auth is still being resolved. Without
  // this the navigation flashes for a frame before the effect redirects to the IdP.
  if (
    !publicPath &&
    !unavailable &&
    (meta.isPending || (authMode.mode === "oidc" && (!hasToken || me.isPending)))
  ) {
    return (
      <div
        data-ink
        className="flex min-h-dvh items-center justify-center bg-background"
        role="status"
        aria-label="Checking sign-in"
      >
        <title>ORBIT</title>
        <Loader2 className="h-5 w-5 animate-spin text-muted-foreground" />
      </div>
    );
  }

  // Without /meta there is no navigation worth drawing: say so on a page of its own.
  if (!publicPath && metaDown) {
    return (
      <div data-ink className="flex min-h-dvh flex-col bg-background text-ink-foreground">
        <title>ORBIT</title>
        <div className="flex h-14 items-center px-5">
          <BrandLockup />
        </div>
        <main id="main" className="flex flex-1 items-center justify-center px-4 pb-20">
          <EmptyState
            icon={<CloudOff />}
            title="Can't reach ORBIT right now"
            description={`${metaDown} This page keeps trying and opens by itself when the server is back.`}
            action={
              <Button onClick={() => void meta.refetch()} loading={meta.isFetching}>
                <RefreshCw /> Try again
              </Button>
            }
          />
        </main>
      </div>
    );
  }

  if (publicPath) {
    // Signed-out screens get no navigation: nothing behind it is reachable yet.
    return (
      <div data-ink className="flex min-h-dvh flex-col bg-background text-ink-foreground">
        <title>{title}</title>
        <div className="flex h-14 items-center px-5">
          <BrandLockup />
        </div>
        <main id="main" className="flex flex-1 items-center justify-center px-4 pb-20">
          {children}
        </main>
      </div>
    );
  }

  return (
    <>
      {/* React hoists <title> into <head>; the root layout sets none, so this is the only one. */}
      <title>{title}</title>
      <SignedInShell pathname={pathname}>
        {unavailable ? (
          <EmptyState
            icon={<CloudOff />}
            title="Can't reach ORBIT right now"
            description={`You are still signed in. ${unavailable.message}`}
            action={
              <Button onClick={unavailable.retry} loading={unavailable.retrying}>
                <RefreshCw /> Try again
              </Button>
            }
          />
        ) : (
          children
        )}
      </SignedInShell>
    </>
  );
}

function SignedInShell({ pathname, children }: { pathname: string; children: React.ReactNode }) {
  const reads = shellReads(useMe().data?.permissions);
  const dashboard = useDashboardCounters(reads.agents);
  const counters = reads.agents ? dashboard.data : undefined;
  // Workers are not a menu entry, so Settings says when none is online. A slow poll: the
  // pages that depend on the answer ask more often themselves.
  const workers = useWorkers({ refetchInterval: 60_000, enabled: reads.harnesses });
  const signals = {
    pendingApprovals: counters?.pendingApprovals ?? 0,
    pendingChanges: counters?.pendingChanges ?? 0,
    runningExecutions: reads.executions ? counters?.runningExecutions ?? 0 : 0,
    queuedExecutions: reads.executions ? counters?.queuedExecutions ?? 0 : 0,
    noWorkerOnline: Boolean(reads.harnesses && workers.data && !workers.data.some((worker) => worker.live)),
  };

  return (
    <CommandPaletteProvider>
      <a
        href="#main"
        className="sr-only focus:not-sr-only focus:fixed focus:left-3 focus:top-3 focus:z-[60] focus:rounded-md focus:bg-primary focus:px-3 focus:py-2 focus:text-sm focus:font-medium focus:text-primary-foreground"
      >
        Skip to content
      </a>
      <div className="min-h-dvh bg-background">
        <Sidebar pathname={pathname} signals={signals} />
        <MobileHeader />
        <div className="lg:pl-[15.5rem]">
          <main
            id="main"
            // Focusable so the skip link moves keyboard focus, not only the scroll position.
            tabIndex={-1}
            className="group/main mx-auto w-full max-w-[1180px] px-4 pb-28 focus:outline-none pt-5 sm:px-6 lg:px-10 lg:pb-14 lg:pt-14"
          >
            <BackToSetup />
            <AreaTabs pathname={pathname} signals={signals} />
            {children}
          </main>
        </div>
        <MobileTabBar pathname={pathname} signals={signals} />
      </div>
    </CommandPaletteProvider>
  );
}
