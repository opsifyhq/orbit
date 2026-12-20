"use client";

import type { ReactNode } from "react";
import { RotateCw, X } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";

/**
 * Something the person asked for was refused or failed, and they have to act on it. It
 * stays next to the control until they dismiss it or try again; a toast would be gone
 * before they read it. Plain confirmations ("Saved") stay toasts.
 */
export function ActionNotice({
  title,
  children,
  onDismiss,
  onRetry,
  retryLabel = "Try again",
  retrying,
  tone = "danger",
  className,
}: {
  title: string;
  children?: ReactNode;
  onDismiss?: () => void;
  onRetry?: () => void;
  retryLabel?: string;
  retrying?: boolean;
  tone?: "danger" | "warning";
  className?: string;
}) {
  return (
    <Callout
      tone={tone}
      title={title}
      className={className}
      action={
        onRetry || onDismiss ? (
          <>
            {onRetry ? (
              <Button size="sm" variant="outline" onClick={onRetry} loading={retrying}>
                <RotateCw /> {retryLabel}
              </Button>
            ) : null}
            {onDismiss ? (
              <Button size="sm" variant="ghost" onClick={onDismiss}>
                <X /> Dismiss
              </Button>
            ) : null}
          </>
        ) : undefined
      }
    >
      {children ? <div className="break-words">{children}</div> : null}
    </Callout>
  );
}
