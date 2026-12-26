"use client";

import Link from "next/link";
import { useQuery } from "@tanstack/react-query";
import { ArrowRight } from "lucide-react";

import { ChangeReviewSettings } from "@/components/changes/change-review-settings";
import { DemoDataSection } from "@/components/settings/demo-data-section";
import { LearnMore } from "@/components/settings/shared";
import { Card } from "@/components/ui/card";
import { Field } from "@/components/ui/field";
import { LoadError } from "@/components/ui/load-error";
import { Section } from "@/components/ui/section";
import { Select } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { useSaveDefaultHarness } from "@/lib/default-harness";
import { request } from "@/lib/http";
import { useHarnesses, useMe } from "@/lib/queries";
import { hasPermission } from "@/lib/access";

/** Installation-wide defaults: harness, decision policies that have their own pages, change review. */
export function GeneralTab() {
  return (
    <div className="space-y-8">
      <DefaultHarnessSection />
      <DecisionPolicyPages />
      <ChangeReviewSettings />
      <DemoDataSection />
    </div>
  );
}

function DecisionPolicyPages() {
  return (
    <Section
      title="Tool call policies"
      description="The larger policy editors have their own pages. Platform deny rules and explicit tool policies still apply first."
    >
      <div className="grid gap-3 sm:grid-cols-2">
        <PolicyPageLink
          href="/settings/tool-policies"
          title="Tool policies"
          description="Rules that always ask for approval before a tool call, or refuse it, such as a git push or a change under a folder."
        />
        <PolicyPageLink
          href="/settings/auto-mode"
          title="Auto mode"
          description="Configure the optional control-plane decision model, test its connection and review recent decisions."
        />
        <PolicyPageLink
          href="/settings/self-learning"
          title="Self-learning"
          description="Analyze completed runs and generate instruction-only improvement proposals for review or auto-apply."
        />
      </div>
    </Section>
  );
}

function PolicyPageLink({
  href,
  title,
  description,
}: {
  href: string;
  title: string;
  description: string;
}) {
  return (
    <Link
      href={href}
      className="group flex min-w-0 items-start justify-between gap-3 rounded-xl border bg-card p-4 transition-colors hover:border-border-strong hover:bg-muted/40"
    >
      <span className="min-w-0">
        <span className="block text-sm font-semibold">{title}</span>
        <span className="mt-1 block text-[13px] text-muted-foreground">{description}</span>
      </span>
      <ArrowRight
        className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground transition-transform group-hover:translate-x-0.5 group-hover:text-foreground"
        aria-hidden
      />
    </Link>
  );
}

function DefaultHarnessSection() {
  const me = useMe();
  const canManage = hasPermission(me.data?.permissions, "settings:write");
  const harnesses = useHarnesses();
  const settings = useQuery({
    queryKey: ["harness-settings"],
    queryFn: () => request<{ defaultHarness?: string | null }>("/api/v1/settings/harness"),
    enabled: canManage,
  });
  const save = useSaveDefaultHarness();
  if (!canManage) return null;

  const runnable = (harnesses.data ?? []).filter(
    (harness) => harness.implementationStatus === "available" && harness.enabled,
  );
  const stored = settings.data?.defaultHarness;
  const storedHarness = (harnesses.data ?? []).find((item) => item.kind === stored);
  const storedCannotRun = Boolean(stored) && !runnable.some((item) => item.kind === stored);

  return (
    <Section
      title="Installation default harness"
      description={
        <>
          Used for runs that don&apos;t name a harness, such as scheduled runs whose trigger has
          none. It applies to the whole installation.{" "}
          <LearnMore doc="guide/harnesses#which-harness-a-run-uses" />
        </>
      }
    >
      {!settings.data ? (
        settings.isError ? (
          <LoadError title="The default harness could not be loaded" query={settings} />
        ) : (
          <Skeleton className="h-28 rounded-xl" />
        )
      ) : (
        <Card className="p-4">
          <Field label="Harness" htmlFor="default-harness" hint="Saved as soon as you choose.">
            <Select
              id="default-harness"
              className="sm:max-w-sm"
              value={stored ?? ""}
              disabled={save.isPending}
              onChange={(event) => save.mutate(event.target.value)}
            >
              <option value="">No default (require an explicit choice)</option>
              {runnable.map((harness) => (
                <option key={harness.kind} value={harness.kind}>
                  {harness.name}
                  {harness.kind === "mock" ? " (for testing, no model is called)" : ""}
                </option>
              ))}
              {/* A stored default that can no longer run stays visible, so the select tells the truth. */}
              {storedCannotRun && stored ? (
                <option value={stored} disabled>
                  {storedHarness?.name ?? stored} (cannot run)
                </option>
              ) : null}
            </Select>
          </Field>
        </Card>
      )}
    </Section>
  );
}
