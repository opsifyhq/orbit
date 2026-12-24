import { ChevronRight } from "lucide-react";

import { launchErrorParts } from "@/lib/worker-launches";

/** The launcher's error as one sentence, with its own words a click away. */
export function LaunchError({ error }: { error: string }) {
  const parts = launchErrorParts(error);
  return (
    <div className="space-y-1.5 pt-0.5">
      <p className="break-words text-[13px] text-destructive">{parts.summary}</p>
      {parts.detail && parts.detail !== parts.summary ? (
        <details className="group text-[13px]">
          <summary className="inline-flex min-h-8 cursor-pointer list-none items-center gap-1 rounded-md pr-2 font-medium text-muted-foreground hover:text-foreground [&::-webkit-details-marker]:hidden">
            <ChevronRight className="h-3.5 w-3.5 transition-transform group-open:rotate-90" aria-hidden />
            Launcher output
          </summary>
          <pre className="code-block mt-1 max-h-48 whitespace-pre-wrap text-xs [overflow-wrap:anywhere]" tabIndex={0}>
            {parts.detail}
          </pre>
        </details>
      ) : null}
    </div>
  );
}
