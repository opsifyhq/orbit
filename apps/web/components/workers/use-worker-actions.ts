import { useRef, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { useConfirm } from "@/components/ui/confirm";
import { api } from "@/lib/api";
import {
  archiveWorkerLaunch,
  deleteWorkerLaunch,
  unarchiveWorkerLaunch,
  launchWorkerProfile,
  stopWorkerLaunch,
  workerLaunchLogs,
} from "@/lib/launcher";
import { queryKeys, unwrap } from "@/lib/queries";
import { isLauncherUnreachable } from "@/lib/worker-launches";
import type { WorkerLaunch, WorkerProfile } from "@/lib/types";
import { errorMessage } from "@orbit/api-client";

import { isActive } from "./shared";

/** Launch, relaunch, stop, archive, enable/disable, delete and logs for worker profiles and launches. */
export function useWorkerActions(launchList: WorkerLaunch[]) {
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const [logsLaunch, setLogsLaunch] = useState<{ id: string; name: string } | null>(null);
  const [logs, setLogs] = useState("");
  const [logsError, setLogsError] = useState<string | null>(null);
  const [logsLoading, setLogsLoading] = useState(false);
  const [logsOpen, setLogsOpen] = useState(false);
  const logsCall = useRef(0);

  // A refused launch stays on the page until it is dismissed or a launch works: a toast
  // is gone before anyone has read what to do next.
  const [launchProblem, setLaunchProblem] = useState<{
    profileId: string;
    message: string;
    /** No launcher answered, so starting the worker by hand is the way on. */
    launcherMissing: boolean;
  } | null>(null);

  const launch = useMutation({
    mutationFn: launchWorkerProfile,
    onSuccess: () => {
      setLaunchProblem(null);
      toast.success("Launch requested");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
    },
    onError: (error, profileId) => {
      const message = errorMessage(error);
      // The launcher is an optional service; its absence should not read as a crash.
      // Only "no launcher answered" counts: a launcher that answered with an error has a cause
      // of its own, which the notice shows as it is.
      setLaunchProblem({ profileId, message, launcherMissing: isLauncherUnreachable(message) });
    },
  });

  const relaunch = useMutation({
    mutationFn: async (profileId: string) => {
      const active = launchList.filter((item) => item.profileId === profileId && isActive(item));
      for (const item of active) {
        await stopWorkerLaunch(item.id);
      }
      return launchWorkerProfile(profileId);
    },
    onSuccess: () => {
      toast.success("Relaunch requested");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
      // The stopped worker is offline now; its row must not wait for the next poll.
      void queryClient.invalidateQueries({ queryKey: queryKeys.workers });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const stop = useMutation({
    mutationFn: stopWorkerLaunch,
    onSuccess: () => {
      toast.success("Launch stopped");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
      // The stopped worker is offline now; its row must not wait for the next poll.
      void queryClient.invalidateQueries({ queryKey: queryKeys.workers });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const archive = useMutation({
    mutationFn: archiveWorkerLaunch,
    onSuccess: () => {
      toast.success("Launch archived");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const restore = useMutation({
    mutationFn: unarchiveWorkerLaunch,
    onSuccess: () => {
      toast.success("Launch restored to History");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  // One request per launch: the API archives a launch at a time. Whatever was archived
  // before a failure stays archived, and the toast says how far it got.
  const archiveEnded = useMutation({
    mutationFn: async (ids: string[]) => {
      let done = 0;
      try {
        for (const id of ids) {
          await archiveWorkerLaunch(id);
          done += 1;
        }
      } catch (error) {
        throw new Error(`${done} of ${ids.length} archived. ${errorMessage(error)}`);
      }
      return done;
    },
    onSuccess: (done) => toast.success(`${done} ${done === 1 ? "launch" : "launches"} archived`),
    onError: (error) => toast.error(errorMessage(error)),
    onSettled: () => void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches }),
  });

  const removeLaunch = useMutation({
    mutationFn: deleteWorkerLaunch,
    onSuccess: () => {
      toast.success("Launch deleted");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerLaunches });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const toggle = useMutation({
    mutationFn: async ({ id, enabled }: { id: string; enabled: boolean }) =>
      unwrap(
        await api.POST(
          enabled
            ? "/api/v1/worker-profiles/{profile_id}/enable"
            : "/api/v1/worker-profiles/{profile_id}/disable",
          { params: { path: { profile_id: id } } },
        ),
      ),
    onSuccess: (_data, variables) => {
      toast.success(variables.enabled ? "Setup enabled" : "Setup disabled");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerProfiles });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  const remove = useMutation({
    mutationFn: async (id: string) =>
      unwrap(
        await api.DELETE("/api/v1/worker-profiles/{profile_id}", {
          params: { path: { profile_id: id } },
        }),
      ),
    onSuccess: () => {
      toast.success("Setup deleted");
      void queryClient.invalidateQueries({ queryKey: queryKeys.workerProfiles });
    },
    onError: (error) => toast.error(errorMessage(error)),
  });

  async function loadLogs(launchId: string) {
    // The dialog shows one launch: a slower answer for the one before it is dropped.
    const call = ++logsCall.current;
    setLogs("");
    setLogsError(null);
    setLogsLoading(true);
    try {
      const result = await workerLaunchLogs(launchId);
      if (call === logsCall.current) setLogs(result.logs);
    } catch (error) {
      if (call !== logsCall.current) return;
      const message = errorMessage(error);
      setLogsError(
        isLauncherUnreachable(message)
          ? "ORBIT could not reach the worker launcher, which keeps these logs. Logs from a worker you started yourself are in its own container or process output."
          : message,
      );
    } finally {
      if (call === logsCall.current) setLogsLoading(false);
    }
  }

  async function openLogs(launchId: string, launchName: string) {
    setLogsLaunch({ id: launchId, name: launchName });
    setLogsOpen(true);
    await loadLogs(launchId);
  }

  async function confirmArchiveEnded(items: WorkerLaunch[]) {
    if (!items.length) return;
    const confirmed = await confirm({
      title: `Archive ${items.length} ended ${items.length === 1 ? "launch" : "launches"}?`,
      description: "They move from History to Archived, where each one can be restored or deleted.",
      confirmLabel: "Archive ended launches",
    });
    if (confirmed) archiveEnded.mutate(items.map((item) => item.id));
  }

  async function confirmStopLaunch(item: WorkerLaunch) {
    const confirmed = await confirm({
      title: `Stop ${item.name}?`,
      description: "The worker is stopped. Agents running on it may be interrupted.",
      confirmLabel: "Stop worker",
      destructive: true,
    });
    if (confirmed) stop.mutate(item.id);
  }

  async function confirmRelaunchProfile(profile: WorkerProfile) {
    const confirmed = await confirm({
      title: `Relaunch ${profile.name}?`,
      description:
        "The running worker is stopped and started again. Agents running on it may be interrupted.",
      confirmLabel: "Relaunch worker",
      destructive: true,
    });
    if (confirmed) relaunch.mutate(profile.id);
  }

  async function confirmDeleteProfile(profile: WorkerProfile) {
    const confirmed = await confirm({
      title: `Delete ${profile.name}?`,
      description: "The setup and its settings are removed. This cannot be undone.",
      confirmLabel: "Delete setup",
      destructive: true,
    });
    if (confirmed) remove.mutate(profile.id);
  }

  async function confirmDeleteLaunch(item: WorkerLaunch) {
    const confirmed = await confirm({
      title: `Delete launch ${item.name}?`,
      description:
        "The launch record is removed from ORBIT. The worker has already ended; its setup and executions are kept. This cannot be undone.",
      confirmLabel: "Delete launch",
      destructive: true,
    });
    if (confirmed) removeLaunch.mutate(item.id);
  }

  return {
    launch,
    launchProblem,
    dismissLaunchProblem: () => setLaunchProblem(null),
    archive,
    restore,
    archiveEnded,
    confirmArchiveEnded,
    removeLaunch,
    confirmDeleteLaunch,
    relaunch,
    stop,
    toggle,
    remove,
    openLogs,
    confirmRelaunchProfile,
    confirmDeleteProfile,
    confirmStopLaunch,
    logsDialog: {
      open: logsOpen,
      onOpenChange: setLogsOpen,
      launch: logsLaunch,
      logs,
      error: logsError,
      loading: logsLoading,
      refresh: () => (logsLaunch ? void loadLogs(logsLaunch.id) : undefined),
    },
  };
}
