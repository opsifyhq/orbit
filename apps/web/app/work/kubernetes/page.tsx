"use client";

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
import { deploymentName, namespaceCheck } from "@/lib/namespace-check";
import { useConnections, useMe } from "@/lib/queries";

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
            <Link className="inline-flex text-sm underline" href={`/connections/${connection.id}`}>Inspect connection</Link>
          </>}
        </div>}
    </div>
  );
}
