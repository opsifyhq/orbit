"use client";

import { ActionNotice } from "@/components/action-notice";
import { explainOutputIssue } from "@/lib/output-errors";
import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { Field } from "@/components/ui/field";
import { Select } from "@/components/ui/select";
import { kindLabel, linkReplaces, sendsFor } from "@/lib/output-meta";
import { retargetOutput, updateOutput, type OutputView } from "@/lib/outputs";
import { errorMessage } from "@orbit/api-client";

/** Attach an existing output to the agent/team whose page opened this dialog. */
export function LinkOutputDialog({
  outputs,
  scope,
  id,
}: {
  outputs: OutputView[];
  scope: "agent" | "team";
  id: string;
}) {
  const queryClient = useQueryClient();
  const [open, setOpen] = useState(false);
  const [selected, setSelected] = useState("");
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  const candidates = outputs.filter((output) => !sendsFor(output, scope, id));
  const chosen = candidates.find((output) => output.id === selected);
  const replaces = chosen ? linkReplaces(chosen, scope) : null;

  async function link() {
    const output = outputs.find((item) => item.id === selected);
    if (!output) return;
    setSaving(true);
    setFailure(null);
    try {
      await updateOutput(output.id, retargetOutput(output, scope, id));
      toast.success(`${output.name} linked`);
      setOpen(false);
      setSelected("");
      void queryClient.invalidateQueries({ queryKey: ["outputs"] });
      void queryClient.invalidateQueries({ queryKey: ["sharing"] });
    } catch (error) {
      setFailure(explainOutputIssue("", errorMessage(error)).message);
    } finally {
      setSaving(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <button type="button" className="text-primary underline-offset-4 hover:underline">
          Link existing
        </button>
      </DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Link an existing notification</DialogTitle>
          <DialogDescription>
            Select an existing notification. Its destination and message stay unchanged.
          </DialogDescription>
        </DialogHeader>
        <Field label="Notification" htmlFor="link-output">
          <Select id="link-output" value={selected} onChange={(event) => setSelected(event.target.value)}>
            <option value="">Choose a notification</option>
            {candidates.map((output) => {
              const others = linkReplaces(output, scope);
              return (
                <option key={output.id} value={output.id}>
                  {`${output.name} (${kindLabel(output.kind)})${others ? `, now for ${others}` : ""}`}
                </option>
              );
            })}
          </Select>
        </Field>
        {replaces ? (
          <Callout tone="warning">
            It sends for {replaces} now. Linked here, it sends only for this {scope === "agent" ? "agent" : "agent team"}.
          </Callout>
        ) : null}
        {!candidates.length ? (
          <p className="text-[13px] text-muted-foreground">Every notification is already linked here.</p>
        ) : null}
        {failure ? (
          <ActionNotice title="The notification was not linked" onDismiss={() => setFailure(null)}>
            {failure}
          </ActionNotice>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={() => setOpen(false)}>
            Cancel
          </Button>
          <Button onClick={() => void link()} loading={saving} disabled={!selected}>
            Link
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
