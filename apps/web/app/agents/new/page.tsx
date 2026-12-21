"use client";

import { type CommitAccess } from "@/components/resource-access-fields";
import { resourceSaveOutcome } from "@/lib/resource-save";
import { validationDetails } from "@/lib/http";
import { useRouter } from "next/navigation";
import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";

import { AgentForm } from "@/components/agents/agent-form";
import { GuidedComposer } from "@/components/composer/guided-composer";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { confirmNavigation } from "@/lib/navigation-guard";
import { PageHeader } from "@/components/ui/page-header";
import { api } from "@/lib/api";
import { toAgentDefinitionBody } from "@/lib/agent-body";
import { queryKeys, unwrap } from "@/lib/queries";
import { errorMessage } from "@orbit/api-client";
import type { AgentDefinition } from "@orbit/contracts";
import { RoleGate } from "@/components/role-gate";

/**
 * New agent: Guided setup first, the full form (Agent Studio) as "Set everything myself".
 * `?form=1` opens the form directly and `?composer=1` opens it with a guided draft.
 */
type View = "loading" | "guided" | "form";

export default function NewAgentPage() {
  const router = useRouter();
  const queryClient = useQueryClient();
  const [submitting, setSubmitting] = useState(false);
  const [serverIssues, setServerIssues] = useState<Array<{ path: string; message: string }>>([]);
  const [returnToWork, setReturnToWork] = useState(false);
  const [prefill, setPrefill] = useState<AgentDefinition | undefined>();
  // Not known until the query string is read: showing either screen first would flash.
  const [view, setView] = useState<View>("loading");
  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    setReturnToWork(params.get("returnTo") === "work");
    if (params.get("composer") === "1") {
      try {
        const raw = window.sessionStorage.getItem("orbit:composer:agent");
        if (raw) setPrefill(JSON.parse(raw) as AgentDefinition);
      } catch { /* ignore malformed draft */ }
      setView("form");
    } else {
      setView(params.get("form") === "1" ? "form" : "guided");
    }
  }, []);

  /** Switch between the two ways without leaving the page; the address keeps the choice. */
  function show(next: "guided" | "form", draft?: AgentDefinition) {
    const params = new URLSearchParams(window.location.search);
    params.delete("composer");
    params.delete("form");
    // A guided draft is kept in this tab's storage, so `composer=1` reopens it after a reload.
    if (next === "form") params.set(draft ? "composer" : "form", "1");
    setPrefill(draft);
    const query = params.toString();
    window.history.replaceState(null, "", `${window.location.pathname}${query ? `?${query}` : ""}`);
    setView(next);
  }

  /** After a guided create: back to Start work when it came from there, else the agent's page. */
  function openCreated(agentId: string) {
    router.push(returnToWork ? `/work?createdAgent=${agentId}` : `/agents/${agentId}?created=1`);
  }

  async function handleSubmit(definition: AgentDefinition, commitAccess: CommitAccess) {
    setSubmitting(true);
    setServerIssues([]);
    try {
      const created = unwrap(
        await api.POST("/api/v1/agents", {
          body: toAgentDefinitionBody(definition),
        }),
      );
      const accessSaved = await commitAccess(created.id);
      void queryClient.invalidateQueries({ queryKey: queryKeys.agents() });
      void queryClient.invalidateQueries({ queryKey: queryKeys.dashboard });
      const outcome = resourceSaveOutcome({
        mode: "create",
        saved: "Agent created",
        href: `/agents/${created.id}`,
        accessSaved,
      });
      toast[outcome.tone](outcome.message);
      if (returnToWork && accessSaved) {
        router.push(`/work?createdAgent=${created.id}`);
      } else if (outcome.href) router.push(accessSaved ? `${outcome.href}?created=1` : outcome.href);
    } catch (error) {
      const details = validationDetails(error);
      setServerIssues(details);
      toast.error(details.length > 1 ? "Fix the highlighted fields" : errorMessage(error));
    } finally {
      setSubmitting(false);
    }
  }

  const back = returnToWork ? { href: "/work", label: "Start work" } : { href: "/agents", label: "Agents" };

  if (view !== "form") {
    return (
      <div className="mx-auto max-w-4xl space-y-6">
        <PageHeader
          back={back}
          title="New agent"
          description="Guided setup asks a few plain questions and drafts the agent for you to review. It works without a model provider. Nothing is saved until you choose Create."
          actions={
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                // Guided setup asks before typed answers are dropped, as the form does.
                void confirmNavigation("/agents").then((ok) => {
                  if (ok) show("form");
                });
              }}
            >
              Set everything myself
            </Button>
          }
        />
        <RoleGate permission="agents:write" action="create agents">
          {view === "guided" ? (
            <Card className="p-3 sm:p-5">
              <h2 className="mb-4 text-base font-semibold">Guided setup</h2>
              <GuidedComposer
                resources={["agent"]}
                onCreated={openCreated}
                onApply={(_, rendered) => show("form", rendered as unknown as AgentDefinition)}
              />
            </Card>
          ) : null}
        </RoleGate>
      </div>
    );
  }

  return (
    <div className="space-y-6">
      <PageHeader
        back={back}
        title="Agent Studio: new agent"
        description="Set everything yourself, one section at a time. Saving creates version 1 as a draft you can test."
        actions={
          <Button
            type="button"
            variant="outline"
            onClick={() => {
              // The form asks before unsaved work is dropped, as it does for a link.
              void confirmNavigation("/agents").then((ok) => {
                if (ok) show("guided");
              });
            }}
          >
            Use Guided setup
          </Button>
        }
      />
      <RoleGate permission="agents:write" action="create agents">
        <AgentForm
          key={prefill ? "composer-agent" : "new-agent"}
          initial={prefill}
          serverIssues={serverIssues}
          submitLabel="Create agent"
          submitting={submitting}
          onSubmit={handleSubmit}
          cancelHref={returnToWork ? "/work" : "/agents"}
        />
      </RoleGate>
    </div>
  );
}
