"use client";

import { useState } from "react";
import { ChevronRight, FileText } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { VisibleText } from "@/components/ui/visible-text";
import { sideBySide, visibleIndexes, type SideCell } from "@/lib/diff-rows";
import type { ChangeDiff, DiffFile } from "@/lib/types";
import { cn } from "@/lib/utils";

const STATUS_VARIANT: Record<string, "success" | "destructive" | "info" | "secondary"> = {
  added: "success",
  removed: "destructive",
  modified: "info",
  unchanged: "secondary",
};

/**
 * A line diff of one or more files. Unified when narrow; side by side once the diff
 * itself is at least 44rem wide (a container query, so a side panel does not squeeze it),
 * with the old text on the left. Long unchanged stretches are collapsed around each change.
 */
export function DiffView({ diff }: { diff: ChangeDiff }) {
  const changed = diff.files.filter((file) => file.status !== "unchanged");
  const unchanged = diff.files.length - changed.length;
  return (
    <div className="space-y-3 [container-type:inline-size]">
      <p className="text-[13px] text-muted-foreground">
        <span className="font-medium text-foreground">{diff.fromLabel}</span> →{" "}
        <span className="font-medium text-foreground">{diff.toLabel}</span>
        {changed.length ? (
          <>
            {" · "}
            <span className="tabular text-success">+{diff.additions}</span>{" "}
            <span className="tabular text-destructive">−{diff.deletions}</span>
            {" in "}
            {changed.length === 1 ? "1 file" : `${changed.length} files`}
          </>
        ) : null}
        {unchanged ? ` · ${unchanged} unchanged` : null}
      </p>
      {changed.length ? (
        changed.map((file) => <FileDiff key={file.path} file={file} defaultOpen={changed.length <= 3} />)
      ) : (
        <p className="rounded-lg border bg-subtle px-4 py-6 text-center text-sm text-muted-foreground">
          No differences.
        </p>
      )}
    </div>
  );
}

function FileDiff({ file, defaultOpen }: { file: DiffFile; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <div className="overflow-hidden rounded-lg border">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="flex w-full items-center gap-2 bg-subtle px-3 py-2 text-left hover:bg-muted/60"
      >
        <ChevronRight
          className={cn("h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform", open && "rotate-90")}
        />
        <FileText className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate font-mono text-xs"><VisibleText>{file.path}</VisibleText></span>
        <Badge variant={STATUS_VARIANT[file.status] ?? "secondary"}>{file.status}</Badge>
        {file.tooLarge ? null : (
          <span className="tabular shrink-0 text-xs">
            <span className="text-success">+{file.additions}</span>{" "}
            <span className="text-destructive">−{file.deletions}</span>
          </span>
        )}
      </button>
      {open ? (
        file.tooLarge ? (
          <p className="px-4 py-3 text-[13px] text-muted-foreground">
            Too large to compare line by line.
          </p>
        ) : (
          <>
            <Unified file={file} />
            <SideBySide file={file} />
          </>
        )
      ) : null}
    </div>
  );
}

const LINE_TONE: Record<string, string> = {
  insert: "bg-success/10",
  delete: "bg-destructive/10",
  equal: "",
};
const MARK: Record<string, string> = { insert: "+", delete: "−", equal: " " };

function Gap() {
  return (
    <tr>
      <td colSpan={4} className="bg-subtle px-3 py-1 text-center text-xs text-muted-foreground">
        ⋯ unchanged lines hidden
      </td>
    </tr>
  );
}

function Unified({ file }: { file: DiffFile }) {
  const shown = visibleIndexes(file.lines.map((line) => line.op));
  return (
    <div className="max-h-[60vh] overflow-auto [@container(min-width:44rem)]:hidden">
      <table className="w-full border-collapse font-mono text-xs leading-5">
        <tbody>
          {shown.map((index, position) => {
            if (index === null) return <Gap key={`gap-${position}`} />;
            const line = file.lines[index];
            return (
              <tr key={index} className={LINE_TONE[line.op]}>
                <td className="w-8 select-none px-1.5 text-right align-top text-muted-foreground tabular">
                  {line.oldLine ?? ""}
                </td>
                <td className="w-8 select-none px-1.5 text-right align-top text-muted-foreground tabular">
                  {line.newLine ?? ""}
                </td>
                <td className="w-4 select-none align-top text-muted-foreground">{MARK[line.op]}</td>
                <td className="whitespace-pre-wrap break-all pr-3"><VisibleText>{line.text || " "}</VisibleText></td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function Cell({ cell }: { cell: SideCell | null }) {
  return (
    <>
      <td
        className={cn(
          "w-10 select-none border-r px-1.5 text-right align-top text-muted-foreground tabular",
          cell ? LINE_TONE[cell.op] : "bg-subtle",
        )}
      >
        {cell?.line ?? ""}
      </td>
      <td
        className={cn(
          "w-1/2 whitespace-pre-wrap break-all px-2 align-top",
          cell ? LINE_TONE[cell.op] : "bg-subtle",
        )}
      >
        <VisibleText>{cell ? cell.text || " " : ""}</VisibleText>
      </td>
    </>
  );
}

function SideBySide({ file }: { file: DiffFile }) {
  const rows = sideBySide(file.lines);
  const shown = visibleIndexes(rows.map((row) => (row.left?.op === "equal" ? "equal" : "change")));
  return (
    <div className="hidden max-h-[70vh] overflow-auto [@container(min-width:44rem)]:block">
      <table className="w-full table-fixed border-collapse font-mono text-xs leading-5">
        <colgroup>
          <col className="w-10" />
          <col />
          <col className="w-10" />
          <col />
        </colgroup>
        <tbody>
          {shown.map((index, position) => {
            if (index === null) return <Gap key={`gap-${position}`} />;
            const row = rows[index];
            return (
              <tr key={index} className="border-b border-border/40 last:border-b-0">
                <Cell cell={row.left} />
                <Cell cell={row.right} />
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
