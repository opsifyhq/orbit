"use client";

import { useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { Sparkles } from "lucide-react";

import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { Field } from "@/components/ui/field";
import { PageHeader } from "@/components/ui/page-header";
import { Select } from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { request } from "@/lib/http";
import { useProviders } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import { copyText } from "@/lib/browser";
import { toast } from "sonner";

type ComposeResponse = {
  draft: unknown;
  rendered: unknown;
  warnings: string[];
  provenance: { templateVersion: number; model: string | null; fallback: boolean; tokens: number; latencyMs: number; generatedAt: string };
};

export default function ComposerPage() {
  const providers = useProviders();
  const router = useRouter();
  const [resource, setResource] = useState<"agent" | "skill" | "team">("agent");
  const [providerId, setProviderId] = useState("");
  const [model, setModel] = useState("");
  const [purpose, setPurpose] = useState("");
  const [audience, setAudience] = useState("");
  const [inputs, setInputs] = useState("");
  const [outputs, setOutputs] = useState("");
  const [constraints, setConstraints] = useState("");
  const [forbidden, setForbidden] = useState("");
  const [escalation, setEscalation] = useState("");
  const [failure, setFailure] = useState("");
  const [format, setFormat] = useState("");
  const [tools, setTools] = useState("");
  const [roles, setRoles] = useState("");
  const compose = useMutation({
    mutationFn: () =>
      request<ComposeResponse>("/api/v1/composer/draft", {
        method: "POST",
        body: JSON.stringify({
          resource,
          providerId: providerId || undefined,
          model: model || undefined,
          useModel: Boolean(providerId && model),
          answers: {
            purpose, audience, inputs, outputs, constraints,
            forbiddenActions: forbidden, escalation, failureBehavior: failure,
            outputFormat: format,
            requiredTools: tools.split(",").map((v) => v.trim()).filter(Boolean),
            roles: roles.split(",").map((v) => v.trim()).filter(Boolean),
          },
        }),
      }),
    onError: (error) => toast.error(errorMessage(error)),
  });
  const usable = (providers.data ?? []).filter((p) => p.kind !== "harness_managed" && p.enabled);
  const selected = usable.find((p) => p.id === providerId);
  const result = compose.data;
  return (
    <div className="mx-auto max-w-5xl space-y-6">
      <PageHeader title="Guided setup" description="Answer a few questions to draft an agent, skill or team. The model is optional; deterministic templates work without it. Nothing is saved or activated automatically." />
      <Card className="space-y-4 p-4 sm:p-5">
        <div className="grid gap-4 sm:grid-cols-3">
          <Field label="Resource" htmlFor="composer-resource">
            <Select id="composer-resource" value={resource} onChange={(e) => setResource(e.target.value as typeof resource)}>
              <option value="agent">Agent</option><option value="skill">Skill</option><option value="team">Agent team</option>
            </Select>
          </Field>
          <Field label="AI provider" htmlFor="composer-provider" optional>
            <Select id="composer-provider" value={providerId} onChange={(e) => setProviderId(e.target.value)}>
              <option value="">Deterministic template only</option>
              {usable.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
            </Select>
          </Field>
          <Field label="Model" htmlFor="composer-model" optional hint="Required only when using AI.">
            <input id="composer-model" className="flex h-9 w-full rounded-md border bg-background px-3 text-sm" value={model} onChange={(e) => setModel(e.target.value)} placeholder={selected ? String((selected.config as { model?: string })?.model ?? "") : "model id"} />
          </Field>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Purpose" htmlFor="composer-purpose"><Textarea id="composer-purpose" value={purpose} onChange={(e) => setPurpose(e.target.value)} placeholder="What should this resource accomplish?" /></Field>
          <Field label="Audience / role" htmlFor="composer-audience" optional><Textarea id="composer-audience" value={audience} onChange={(e) => setAudience(e.target.value)} /></Field>
          <Field label="Inputs" htmlFor="composer-inputs" optional><Textarea id="composer-inputs" value={inputs} onChange={(e) => setInputs(e.target.value)} /></Field>
          <Field label="Expected outputs" htmlFor="composer-outputs" optional><Textarea id="composer-outputs" value={outputs} onChange={(e) => setOutputs(e.target.value)} /></Field>
          <Field label="Constraints" htmlFor="composer-constraints" optional><Textarea id="composer-constraints" value={constraints} onChange={(e) => setConstraints(e.target.value)} /></Field>
          <Field label="Forbidden actions / refusal rules" htmlFor="composer-forbidden" optional><Textarea id="composer-forbidden" value={forbidden} onChange={(e) => setForbidden(e.target.value)} /></Field>
          <Field label="Escalation" htmlFor="composer-escalation" optional><Textarea id="composer-escalation" value={escalation} onChange={(e) => setEscalation(e.target.value)} /></Field>
          <Field label="Failure behavior" htmlFor="composer-failure" optional><Textarea id="composer-failure" value={failure} onChange={(e) => setFailure(e.target.value)} /></Field>
          <Field label="Output format" htmlFor="composer-format" optional><Textarea id="composer-format" value={format} onChange={(e) => setFormat(e.target.value)} /></Field>
          <Field label="Required CLI tools" htmlFor="composer-tools" optional hint="Comma-separated; unknown tools are omitted with a warning."><Textarea id="composer-tools" value={tools} onChange={(e) => setTools(e.target.value)} /></Field>
          {resource === "team" ? <Field label="Roles" htmlFor="composer-roles" optional hint="Comma-separated role names."><Textarea id="composer-roles" value={roles} onChange={(e) => setRoles(e.target.value)} /></Field> : null}
        </div>
        <Button type="button" loading={compose.isPending} disabled={!purpose.trim()} onClick={() => compose.mutate()}><Sparkles /> Generate draft</Button>
      </Card>
      {result ? (
        <Card className="space-y-3 p-4 sm:p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="text-sm font-semibold">Draft preview</h2>
            <div className="flex flex-wrap gap-2">
              <Button type="button" size="sm" variant="outline" onClick={async () => { if (await copyText(JSON.stringify(result.rendered, null, 2))) toast.success("Copied"); }}>Copy JSON</Button>
              <Button type="button" size="sm" onClick={() => {
                window.sessionStorage.setItem(`orbit:composer:${resource}`, JSON.stringify(result.rendered));
                router.push(resource === "agent" ? "/agents/new?composer=1" : resource === "skill" ? "/skills/new?composer=1" : "/agent-teams/new?composer=1");
              }}>Apply to editor</Button>
            </div>
          </div>
          <p className="text-xs text-muted-foreground">Template v{result.provenance.templateVersion} · {result.provenance.fallback ? "deterministic fallback" : `AI ${result.provenance.model ?? ""}`} · {result.provenance.tokens} tokens · {result.provenance.latencyMs} ms.</p>
          {result.warnings.length ? <Callout tone="warning" title="Review warnings"><ul className="list-disc pl-4">{result.warnings.map((w, i) => <li key={i}>{w}</li>)}</ul></Callout> : null}
          <pre className="max-h-[520px] overflow-auto rounded-md border bg-muted/40 p-3 text-xs">{JSON.stringify(result.rendered, null, 2)}</pre>
          <p className="text-[13px] text-muted-foreground">Apply opens the normal Studio with a prefilled draft for review. Nothing is saved until you press Create. Composer drafts never grant connectors, tools, credentials or autonomy.</p>
        </Card>
      ) : null}
    </div>
  );
}
