"use client";

import { useQuery } from "@tanstack/react-query";
import { Button } from "@/components/ui/button";
import { api } from "@/lib/api";
import { formatDateTime } from "@/lib/utils";
import Link from "next/link";
import { useState } from "react";
import { canReviewIncidents } from "@/lib/access";
import { Callout } from "@/components/ui/callout";
import { Field } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { LoadError } from "@/components/ui/load-error";
import { PageHeader } from "@/components/ui/page-header";
import { Select } from "@/components/ui/select";
import { docRoute } from "@/lib/docs";
import { deploymentName, namespaceCheck, observationLabel } from "@/lib/namespace-check";
import { useConnections, useMe, unwrap } from "@/lib/queries";

export default function NamespaceCheckPage() {
  const query = useConnections();
  const me = useMe().data;
  const options = query.data?.filter((c) => c.connectorSlug === "kubernetes") ?? [];
  const [id, select] = useState("");
  const [namespace, choose] = useState("");
  const [name, edit] = useState("");
  const connection = options.find((c) => c.id === id);
  const check = connection && namespaceCheck(connection);
  const scoped = check?.namespaces.includes(namespace);
  return (
    <div className="space-y-6">
      <PageHeader
        title="Check namespace access"
        back={{ href: "/work", label: "Start work" }}
        description="See whether a Kubernetes connection's saved settings allow reading one Deployment. Nothing is sent to the cluster and no model is called."
      />
      {canReviewIncidents(me?.permissions, me?.user.role) && <Link className="inline-block underline" href="/work/kubernetes/incidents">Review incident reports of watched Deployments</Link>}
      {query.isError ? <LoadError title="Could not load connections" query={query} /> :
        query.isPending ? <p role="status">Loading connections…</p> :
        !options.length ? <Callout tone="info" title="Kubernetes connection needed">
          <Link className="underline" href="/connections">Review connections</Link> or ask your administrator for a namespace reader.
        </Callout> :
        <div className="max-w-2xl space-y-5 rounded-xl border p-4 sm:p-6">
          <Field label="Kubernetes connection">
            <Select value={connection?.id ?? ""} onChange={(e) => { select(e.target.value); choose(""); edit(""); }}>
              <option value="">Choose a reader</option>
              {options.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}
            </Select>
          </Field>
          {connection && check && <>
            <Field label="Namespace">
              <Select value={scoped ? namespace : ""} disabled={!check.namespaces.length} onChange={(e) => { choose(e.target.value); edit(""); }}>
                <option value="">Choose a namespace</option>
                {check.namespaces.map((n) => <option key={n}>{n}</option>)}
              </Select>
            </Field>
            {scoped && <Field label="Deployment name">
              <Input value={name} onChange={(e) => edit(e.target.value)} autoComplete="off" maxLength={253} />
            </Field>}
            <div role="status" className="space-y-3 break-words">
              {scoped && name && !deploymentName(name) && <p>Enter a lowercase Deployment name without a namespace or path.</p>}
              {check.problems.length ? <Callout tone="warning" title="Review reader permissions">
                <ul className="list-disc space-y-1 pl-4">{check.problems.map((p) => <li key={p}>{p}</li>)}</ul>
              </Callout> : scoped && deploymentName(name) ? <Callout tone="info" title="The saved settings allow reading this Deployment">
                <p className="break-all">{namespace}/{name}</p>
                <p>{check.logs ? "Revision-bound log signals are declared. The reader needs access to sensitive pod logs." : "Pod logs are excluded."}</p>
                <p>This compares saved settings only: the cluster was not asked, and no run has started.</p>
                <p>
                  To have ORBIT watch this Deployment and report a failure, follow{" "}
                  <Link className="underline" href={`${docRoute("guide/kubernetes-connector")}#observe-one-deployment`}>Observe one Deployment</Link>.
                  It is set up through the API today.
                </p>
              </Callout> : null}
            </div>
            {scoped && deploymentName(name) && canReviewIncidents(me?.permissions, me?.user.role) && (
              <StoredObservation key={JSON.stringify([connection.id, namespace, name])}
                connection={connection.id} namespace={namespace} name={name} />
            )}
            <Link className="inline-flex text-sm underline" href={`/connections/${connection.id}`}>Inspect connection</Link>
          </>}
        </div>}
    </div>
  );
}

function StoredObservation(target: { connection: string; namespace: string; name: string }) {
  const [open, setOpen] = useState(false);
  const query = useQuery({
    queryKey: ["incidents", "deployment", target],
    enabled: open,
    retry: false,
    gcTime: 0,
    refetchInterval: open ? 5000 : false,
    queryFn: async ({ signal }) => {
      const result = await api.GET("/api/v1/incidents/deployments", { params: { query: target }, signal });
      if (result.response.status === 404) return "unregistered" as const;
      if (result.response.status === 409) return "ambiguous" as const;
      return unwrap(result);
    },
  });
  const sample = query.data;
  return (
    <section className="space-y-3 border-t pt-4 text-sm">
      <h2 className="font-medium">Recorded readiness</h2>
      <p>Read stored evidence for this connection and target. This does not start a worker or call a model.</p>
      <Button variant="outline" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? "Stop reviewing" : "Check stored observations"}
      </Button>
      {open && (query.isError ? <LoadError title="Could not read observations" query={query} /> :
        !sample ? <p role="status">Looking up the observer…</p> :
        sample === "unregistered" ? <p role="status">No observer is registered for this target. Readiness is unknown.</p> :
        sample === "ambiguous" ? <p role="status">Multiple Deployment identities match. Check the UID in incident history.</p> :
        <div className="space-y-2 break-words">
          <p role="status" className="font-medium">{observationLabel(sample)}</p>
          <p className="break-all">Deployment UID {sample.uid}</p>
          {sample.observedAt && <p>Last sample {formatDateTime(sample.observedAt)} · {sample.available ?? "?"} of {sample.desired ?? "?"} available</p>}
          {sample.lastFailure && <p>Last recorded read failure · {sample.lastFailure}</p>}
          {sample.incident ? <>
            {sample.reason === "cooldown" && <p>Investigation suppressed during cooldown.</p>}
            {sample.reason === "budget_exhausted" && <p>Investigation budget exhausted.</p>}
            <Link className="inline-block underline" href={`/work/kubernetes/incidents/${sample.incident}`}>Review latest incident and delivery</Link>
          </> : <p>No recorded incident for this observer.</p>}
        </div>)}
    </section>
  );
}
