"use client";

import { Copy, RefreshCw } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Skeleton } from "@/components/ui/skeleton";
import { copyText } from "@/lib/browser";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

/** The last lines of a launch's runtime output. */
export function LogsDialog({
  open,
  onOpenChange,
  name,
  logs,
  error,
  loading,
  onRefresh,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  name: string | undefined;
  logs: string;
  error: string | null;
  loading: boolean;
  onRefresh: () => void;
}) {
  async function copy() {
    if (await copyText(logs)) toast.success("Logs copied");
    else toast.error("Copying is not available in this browser");
  }
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-3xl">
        <DialogHeader>
          <DialogTitle>Logs for {name}</DialogTitle>
          <DialogDescription>The last 200 lines from the launcher runtime.</DialogDescription>
        </DialogHeader>
        {loading ? (
          <Skeleton className="h-40" />
        ) : error ? (
          <Callout tone="danger" title="The logs could not be read">
            {error}
          </Callout>
        ) : logs ? (
          <pre
            className="code-block max-h-[60vh] whitespace-pre-wrap [overflow-wrap:anywhere]"
            tabIndex={0}
            aria-label={`Logs for ${name ?? "this launch"}`}
          >
            {logs}
          </pre>
        ) : (
          <p className="rounded-lg border border-dashed p-4 text-[13px] text-muted-foreground">
            No log output yet. A launch that never started a container has nothing to show.
          </p>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onRefresh} loading={loading}>
            <RefreshCw /> Refresh
          </Button>
          <Button variant="outline" onClick={() => void copy()} disabled={loading || !logs}>
            <Copy /> Copy logs
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** Shown when a save changes something a running worker only picks up after a restart. */
export function RelaunchOnSaveDialog({
  open,
  onOpenChange,
  launchCount,
  onSaveOnly,
  onSaveAndRelaunch,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  launchCount: number;
  onSaveOnly: () => void;
  onSaveAndRelaunch: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Relaunch the worker now?</DialogTitle>
          <DialogDescription>
            This profile has a running worker and your changes need a restart to apply. Agents
            running on it may be interrupted.
          </DialogDescription>
        </DialogHeader>
        <p className="text-[13px] text-muted-foreground">
          {launchCount} {launchCount === 1 ? "launch" : "launches"} will be stopped and launched again.
        </p>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button variant="outline" onClick={onSaveOnly}>
            Save only
          </Button>
          <Button onClick={onSaveAndRelaunch}>Save and relaunch</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
