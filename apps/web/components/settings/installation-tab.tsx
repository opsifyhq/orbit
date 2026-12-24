"use client";

import Link from "next/link";

import { useSignInMode } from "@/components/access/people/data";
import { signInModeLabel } from "@/components/settings/sign-in-tab";
import { LearnMore } from "@/components/settings/shared";
import { Badge } from "@/components/ui/badge";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { DescriptionList } from "@/components/ui/description-list";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { ACCESS_ROUTES } from "@/lib/access";
import { docRoute } from "@/lib/docs";
import { humanizeIdentifier } from "@/lib/presentation";
import { useLicense, useMeta } from "@/lib/queries";
import { formatDate, titleCase } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

/** Installation capabilities from `GET /meta`, in the words an operator uses. */
const FEATURE_LABELS: Record<string, string> = {
  harnessExecution: "Running agents",
  connectorsInvocation: "Connector tools in runs",
  approvals: "Approvals",
  scheduledTriggers: "Scheduled runs",
  webhookTriggers: "Runs started by webhooks",
  oidc: "Single sign-on",
  apiTokens: "API tokens",
  workerLauncher: "Starting workers from ORBIT",
};

/** Licensed feature flags (`custom_roles`) in words. */
const LICENSED_FEATURE_LABELS: Record<string, string> = {
  custom_roles: "Custom roles",
  teams: "Access teams",
  resource_permissions: "Sharing with people and teams",
};

/** License usage counters and the limit each is measured against. */
const USAGE_ROWS: Array<{ key: string; label: string; limitKeys: string[] }> = [
  { key: "seats", label: "People (seats)", limitKeys: ["seats"] },
  { key: "agents", label: "Agents", limitKeys: ["agents"] },
  { key: "workers", label: "Workers", limitKeys: ["workers"] },
  { key: "executionsToday", label: "Runs today", limitKeys: ["executionsPerDay", "executions_per_day"] },
];

const ENVIRONMENT_LABELS: Record<string, string> = {
  development: "Development",
  production: "Production",
  staging: "Staging",
  test: "Test",
};

/** Counts with thousands separators ("10,000"); anything else as text. */
function count(value: unknown): string {
  return typeof value === "number" ? value.toLocaleString("en") : String(value);
}

/** The license and what this installation is: version, sign-in and enabled features. */
export function InstallationTab() {
  const license = useLicense();

  return (
    <div className="space-y-8">
      <Section
        title="License"
        description={
          <>
            Which edition is installed, until when, and how much of it is in use.{" "}
            <LearnMore doc="guide/licensing" />
          </>
        }
      >
        {license.isLoading ? (
          <Skeleton className="h-32 rounded-xl" />
        ) : license.data ? (
          <LicenseDetails data={license.data} />
        ) : (
          <Callout tone="neutral">License status is unavailable.</Callout>
        )}
      </Section>

      <InstallationDetails />
    </div>
  );
}

function InstallationDetails() {
  const meta = useMeta();
  const mode = useSignInMode();

  return (
    <Section title="This installation">
      {meta.isLoading ? (
        <Skeleton className="h-40 rounded-xl" />
      ) : meta.data ? (
        <div className="grid gap-4 lg:grid-cols-2">
          <Card className="p-4">
            <DescriptionList
              items={[
                { label: "ORBIT version", value: <span className="tabular">{meta.data.version}</span> },
                {
                  label: "Environment",
                  value: ENVIRONMENT_LABELS[meta.data.environment] ?? titleCase(meta.data.environment),
                },
                { label: "Sign-in", value: signInModeLabel(mode) },
                { label: "API version", value: meta.data.apiVersion },
              ]}
            />
          </Card>
          <Card className="p-4">
            <h3 className="mb-3 text-[13px] font-medium text-muted-foreground">What this installation can do</h3>
            <ul className="divide-y text-[13px]">
              {Object.entries(meta.data.features).map(([feature, enabled]) => (
                <li key={feature} className="flex items-center justify-between gap-3 py-2 first:pt-0 last:pb-0">
                  <span>{FEATURE_LABELS[feature] ?? humanizeIdentifier(feature)}</span>
                  <Badge variant={enabled ? "success" : "outline"}>{enabled ? "On" : "Off"}</Badge>
                </li>
              ))}
            </ul>
          </Card>
        </div>
      ) : (
        <Callout tone="danger" title="Could not load installation details">
          {errorMessage(meta.error)}
        </Callout>
      )}
    </Section>
  );
}

function LicenseDetails({ data }: { data: NonNullable<ReturnType<typeof useLicense>["data"]> }) {
  const { license, usage, warnings } = data;
  // Show a positive countdown to the end of grace, not negative expiry days.
  const graceDays = license.graceEndsAt
    ? Math.max(0, Math.ceil((Date.parse(license.graceEndsAt) - Date.now()) / (24 * 60 * 60 * 1000)))
    : null;
  const advertisedFeatures = license.availableFeatures ?? license.features;
  const limits = (license.limits ?? {}) as Record<string, unknown>;
  const usageValues = (usage ?? null) as Record<string, unknown> | null;

  if (!license.valid) {
    return (
      <Callout tone="info" title="Community edition">
        No valid license is installed. Install an offline license to unlock custom roles, access
        teams and sharing.{" "}
        <Link href={docRoute("guide/licensing")} className="font-medium text-primary underline-offset-4 hover:underline">
          How licensing works
        </Link>
      </Callout>
    );
  }

  return (
    <div className="space-y-3">
      {warnings.length ? (
        <Callout tone="warning" title="License warnings">
          <ul className="list-disc pl-4">
            {warnings.map((warning) => (
              <li key={warning}>{warning}</li>
            ))}
          </ul>
        </Callout>
      ) : null}
      <div className="grid gap-4 lg:grid-cols-2">
        <Card className="p-4">
          <DescriptionList
            items={[
              { label: "Edition", value: <Badge variant="success">{titleCase(license.tier)}</Badge> },
              license.customer ? { label: "Licensed to", value: license.customer } : null,
              license.grace ? { label: "Status", value: <Badge variant="warning">Grace period</Badge> } : null,
              { label: "Expires", value: license.expiresAt ? formatDate(license.expiresAt) : "Never" },
              license.grace
                ? {
                    label: "Grace ends",
                    value: graceDays === null ? "Grace period" : `in ${graceDays} ${graceDays === 1 ? "day" : "days"}`,
                  }
                : typeof license.daysRemaining === "number"
                  ? { label: "Days left", value: <span className="tabular">{Math.max(0, license.daysRemaining)}</span> }
                  : null,
            ]}
          />
        </Card>
        {usageValues ? (
          <Card className="p-4">
            <h3 className="mb-3 text-[13px] font-medium text-muted-foreground">In use</h3>
            <DescriptionList
              items={[
                ...USAGE_ROWS.filter((row) => row.key in usageValues).map((row) => {
                  const limit = row.limitKeys.map((key) => limits[key]).find((value) => value != null);
                  const value = (
                    <span className="tabular">
                      {count(usageValues[row.key])}
                      {limit ? <span className="font-normal text-muted-foreground"> of {count(limit)}</span> : null}
                    </span>
                  );
                  return {
                    label: row.label,
                    value:
                      row.key === "seats" ? (
                        <Link href={ACCESS_ROUTES.people} className="underline-offset-4 hover:underline">
                          {value}
                        </Link>
                      ) : (
                        value
                      ),
                  };
                }),
                // Counters this page does not know yet still show, in plain words.
                ...Object.keys(usageValues)
                  .filter((key) => !USAGE_ROWS.some((row) => row.key === key))
                  .map((key) => ({
                    label: humanizeIdentifier(key),
                    value: <span className="tabular">{count(usageValues[key])}</span>,
                  })),
              ]}
            />
          </Card>
        ) : null}
      </div>
      <div className="space-y-1.5">
        <h3 className="text-[13px] font-medium text-muted-foreground">Included in this license</h3>
        {advertisedFeatures.length ? (
          <ul className="flex flex-wrap gap-1.5">
            {advertisedFeatures.map((feature) => (
              <li key={feature}>
                <Badge variant="outline">{LICENSED_FEATURE_LABELS[feature] ?? humanizeIdentifier(feature)}</Badge>
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-[13px] text-muted-foreground">No extra features.</p>
        )}
        {license.features.length > advertisedFeatures.length ? (
          <p className="text-[13px] text-muted-foreground">
            The license also names features this version of ORBIT does not have yet. They are
            not shown.
          </p>
        ) : null}
      </div>
    </div>
  );
}
