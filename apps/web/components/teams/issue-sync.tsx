"use client";

import { RotateCw } from "lucide-react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { hasOutstanding, operationLabel, syncDetail, syncView } from "@/lib/issue-sync";
import { getIssueSync, retryIssueSync } from "@/lib/teams";
import { cn, relativeTime } from "@/lib/utils";

/**
 * Whether the run's source issue shows its outcome, per operation. Separate from the
 * delivery result: a retry here only writes the comment and labels that are missing.
 * Renders nothing for runs without a source issue.
 */
export function IssueSyncPanel({ runId, finished, canRetry }: { runId: string; finished: boolean; canRetry: boolean }) {
  const queryClient = useQueryClient();
  const key = ["team-run-issue-sync", runId];
  const sync = useQuery({
    queryKey: key,
    queryFn: () => getIssueSync(runId),
    enabled: finished,
    refetchInterval: (query) => (query.state.data?.some((operation) => operation.state === "pending") ? 15_000 : false),
  });
  const retry = useMutation({
    mutationFn: () => retryIssueSync(runId),
    onSuccess: (operations) => {
      queryClient.setQueryData(key, operations);
      if (hasOutstanding(operations)) toast.error("The issue is still not up to date");
      else toast.success("Issue updated");
    },
    onError: (error) => toast.error(`The issue could not be updated: ${errorMessage(error)}`),
  });
  const operations = sync.data ?? [];
  if (!operations.length) return null;
  const { repository, issue } = operations[0];
  return (
    <Card>
      <CardHeader className="gap-2 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 space-y-1">
          <CardTitle as="h2">Source issue</CardTitle>
          <p className="break-words text-sm text-muted-foreground">
            Whether {repository}#{issue} shows this result. This is separate from the delivery above.
          </p>
        </div>
        {canRetry && hasOutstanding(operations) ? (
          <Button size="sm" variant="outline" loading={retry.isPending} onClick={() => retry.mutate()}>
            <RotateCw /> Update issue
          </Button>
        ) : null}
      </CardHeader>
      <CardContent className="p-0 sm:p-0">
        <ul className="divide-y border-t">
          {operations.map((operation) => {
            const view = syncView(operation.state);
            const detail = syncDetail(operation, relativeTime);
            return (
              <li
                key={operation.operation}
                className="flex flex-col gap-1 px-4 py-2.5 sm:flex-row sm:items-baseline sm:gap-3 sm:px-5"
              >
                <span className="text-sm font-medium sm:w-48 sm:shrink-0">{operationLabel(operation.operation)}</span>
                <span
                  className={cn(
                    "min-w-0 flex-1 break-words text-[13px] text-muted-foreground",
                    !detail && "hidden sm:block",
                  )}
                >
                  {detail}
                  {operation.state !== "synchronized" && operation.lastAttemptAt
                    ? ` Last attempt ${relativeTime(operation.lastAttemptAt)}.`
                    : ""}
                </span>
                {view ? (
                  <Badge variant={view.tone} className="self-start sm:self-auto">
                    {view.label}
                  </Badge>
                ) : null}
              </li>
            );
          })}
        </ul>
      </CardContent>
    </Card>
  );
}
