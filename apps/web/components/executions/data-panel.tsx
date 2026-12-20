"use client";

import { useState } from "react";
import { Copy } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Markdown } from "@/components/ui/markdown";
import { Segmented } from "@/components/ui/segmented";
import { copyText } from "@/lib/browser";
import { renderOutput } from "@/lib/run-view";

/** A payload shown as readable text first, with the raw JSON one click away. */
export function DataPanel({
  title,
  value,
  preferText,
  rawOnly,
  markdown,
  empty,
}: {
  title: string;
  value: unknown;
  preferText?: string;
  rawOnly?: boolean;
  /** Render the text as Markdown (agent answers) instead of plain text. */
  markdown?: boolean;
  empty: string;
}) {
  const [view, setView] = useState<"text" | "json">(rawOnly ? "json" : "text");
  const hasValue = value !== null && value !== undefined;
  const json = hasValue ? JSON.stringify(value, null, 2) : "";
  const text = preferText ?? renderOutput(value);

  return (
    <>
      <CardHeader className="flex-row items-center justify-between gap-3">
        <CardTitle as="h2">{title}</CardTitle>
        {hasValue ? (
          <div className="flex items-center gap-1.5">
            {rawOnly ? null : (
              <Segmented
                label={`${title} format`}
                size="sm"
                value={view}
                onChange={setView}
                options={[
                  { value: "text", label: markdown ? "Formatted" : "Text" },
                  { value: "json", label: "JSON" },
                ]}
              />
            )}
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label={`Copy ${title.toLowerCase()}`}
              onClick={async () => {
                if (await copyText(view === "json" ? json : text)) toast.success(`${title} copied`);
                else toast.error("Copying is not available in this browser");
              }}
            >
              <Copy />
            </Button>
          </div>
        ) : null}
      </CardHeader>
      <CardContent>
        {!hasValue ? (
          <p className="text-sm text-muted-foreground">{empty}</p>
        ) : view === "json" ? (
          <pre className="code-block max-h-[520px]">{json}</pre>
        ) : markdown ? (
          <div className="max-h-[640px] overflow-auto">
            <Markdown>{text}</Markdown>
          </div>
        ) : (
          <div className="max-h-[520px] overflow-auto whitespace-pre-wrap break-words text-sm leading-relaxed">
            {text}
          </div>
        )}
      </CardContent>
    </>
  );
}
