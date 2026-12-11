"use client";

export const dynamic = "force-dynamic";

import Link from "next/link";
import { useParams } from "next/navigation";
import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { RefreshCw } from "lucide-react";

import { TeamMembers } from "@/components/access/teams/team-members";
import { TeamResources } from "@/components/access/teams/team-resources";
import {
  isDefaultTeam,
  useIdpGroups,
  useTeamAccess,
} from "@/components/access/teams/use-team-access";
import { useResourceTitle } from "@/components/shell/use-resource-title";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { PageHeader } from "@/components/ui/page-header";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { ACCESS_DOCS, ACCESS_ROUTES, TEAM_RESOURCE_TYPES, TEAM_ROLES } from "@/lib/access";
import { listAccessTeams, listTeamResources, type TeamAccessSummary } from "@/lib/access-teams";
import { useHashTab } from "@/lib/use-hash-tab";
import { formatDateTime, relativeTime } from "@/lib/utils";
import { errorMessage } from "@orbit/api-client";

const TEAM_TABS = ["overview", "resources", "members"] as const;
// "How access works" used to be its own tab; it now folds into Resources.
const TAB_ALIASES = { access: "resources" } as const;

export default function AccessTeamPage() {
  const params = useParams<{ id: string }>();
  const teamId = params.id;
  const access = useTeamAccess();
  const [tab, selectTab] = useHashTab(TEAM_TABS, "overview", TAB_ALIASES);
  const [resourceType, setResourceType] = useState("");
  const [explainerOpen, setExplainerOpen] = useState(false);

  useEffect(() => {
    if (window.location.hash === "#access") setExplainerOpen(true);
  }, []);

  const teams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams });
  const team = teams.data?.find((candidate) => candidate.id === teamId);
  useResourceTitle(team?.name, "Access teams");
  const overview = useQuery({
    queryKey: ["team-resources", teamId, "summary"],
    queryFn: () => listTeamResources(teamId, { limit: 1 }),
    enabled: Boolean(teamId),
  });
  const summary = overview.data?.summary;
  const idpGroups = useIdpGroups(team?.slug, access.canWriteSettings);
  const isDefault = isDefaultTeam(team);

  if (overview.isError && !overview.data) {
    return (
      <div className="space-y-6">
        <PageHeader title="Access team" back={{ href: ACCESS_ROUTES.teams, label: "Access teams" }} />
        <Callout tone="danger" title="This access team is not available">
          {errorMessage(overview.error)} You may have lost access, or it may have been deleted.
        </Callout>
      </div>
    );
  }

  function showResources(type: string) {
    setResourceType(type);
    selectTab("resources");
  }

  return (
    <div className="space-y-6">
      <PageHeader
        title={team?.name ?? "Access team"}
        description={
          isDefault
            ? "Everyone in the organization starts here. It decides who can see and change what it owns; it never runs agents."
            : "Who belongs to this access team, what it owns, and what each member may do with it. It never runs agents."
        }
        back={{ href: ACCESS_ROUTES.teams, label: "Access teams" }}
        meta={
          team ? (
            <>
              {isDefault && team.name.trim().toLowerCase() !== "default" ? (
                <Badge variant="secondary">Default access team</Badge>
              ) : null}
              {idpGroups.length ? (
                <span className="inline-flex items-center gap-1.5 text-[13px] text-muted-foreground">
                  <RefreshCw aria-hidden className="h-3.5 w-3.5" />
                  Synced from IdP {idpGroups.length === 1 ? "group" : "groups"}{" "}
                  {idpGroups.map((entry) => entry.group).join(", ")}
                </span>
              ) : null}
              <span className="text-[13px] text-muted-foreground" title={formatDateTime(team.updatedAt)}>
                Updated {relativeTime(team.updatedAt)}
              </span>
            </>
          ) : null
        }
      />

      <Tabs value={tab} onValueChange={selectTab}>
        <TabsList aria-label="Access team sections">
          <TabsTrigger value="overview">Overview</TabsTrigger>
          <TabsTrigger value="resources">Resources</TabsTrigger>
          <TabsTrigger value="members">Members</TabsTrigger>
        </TabsList>

        <TabsContent value="overview" className="space-y-6">
          {!summary ? (
            <Card className="p-5">
              <Skeleton className="h-40" />
            </Card>
          ) : (
            <Overview
              summary={summary}
              isDefault={isDefault}
              onShowResources={showResources}
              onShowMembers={() => selectTab("members")}
            />
          )}
        </TabsContent>

        <TabsContent value="resources">
          <TeamResources
            key={resourceType}
            team={team}
            teamId={teamId}
            teams={teams.data}
            summary={summary}
            initialType={resourceType}
            explainerOpen={explainerOpen}
            ownershipLicensed={access.ownershipLicensed}
            canWriteSettings={access.canWriteSettings}
            isDefault={isDefault}
          />
        </TabsContent>

        <TabsContent value="members">
          <TeamMembers
            team={team}
            teamId={teamId}
            canManage={summary?.canManageTeam}
            licensed={access.teamsLicensed}
            idpGroups={idpGroups}
          />
        </TabsContent>
      </Tabs>
    </div>
  );
}

function Overview({
  summary,
  isDefault,
  onShowResources,
  onShowMembers,
}: {
  summary: TeamAccessSummary;
  isDefault: boolean;
  onShowResources: (type: string) => void;
  onShowMembers: () => void;
}) {
  const people = summary.roles.lead + summary.roles.member + summary.roles.viewer;
  const types = TEAM_RESOURCE_TYPES.filter((entry) => summary.resources[entry.countKey] > 0);
  return (
    <>
      {/* The Default access team is organization-wide on purpose; only other teams warn. */}
      {!isDefault && summary.orgVisibleCount > 0 ? (
        <Callout
          tone="warning"
          title="Wider than this access team"
          action={
            <Button size="sm" variant="outline" onClick={() => onShowResources("")}>
              Review resources
            </Button>
          }
        >
          {summary.orgVisibleCount} {summary.orgVisibleCount === 1 ? "resource it owns is" : "resources it owns are"}{" "}
          visible to the whole organization. Change their visibility to Team unless that sharing is
          intentional.
        </Callout>
      ) : null}

      <Section
        title="People"
        count={people}
        actions={
          <Button size="sm" variant="ghost" onClick={onShowMembers}>
            {summary.canManageTeam ? "Manage members" : "Show members"}
          </Button>
        }
      >
        <Card className="overflow-hidden">
          <dl className="grid grid-cols-3 divide-x">
            {TEAM_ROLES.map((role) => (
              <div key={role.value} className="px-4 py-3">
                <dt className="text-[13px] text-muted-foreground">{role.label}</dt>
                <dd className="mt-0.5 text-lg font-semibold tabular">{summary.roles[role.value]}</dd>
              </div>
            ))}
          </dl>
        </Card>
      </Section>

      <Section
        title="Resources"
        count={summary.resources.total}
        description="What this access team owns, plus organization-wide resources with no owning team."
      >
        {types.length ? (
          <Card className="overflow-hidden">
            <ul className="divide-y">
              {types.map((entry) => (
                <li key={entry.value}>
                  <button
                    type="button"
                    onClick={() => onShowResources(entry.value)}
                    className="flex min-h-11 w-full items-center justify-between gap-3 px-4 py-2.5 text-left text-sm transition-colors hover:bg-muted/50"
                  >
                    <span>{entry.label}</span>
                    <span className="tabular font-medium">{summary.resources[entry.countKey]}</span>
                  </button>
                </li>
              ))}
            </ul>
          </Card>
        ) : (
          <p className="text-[13px] text-muted-foreground">
            Nothing yet.{" "}
            <button
              type="button"
              className="font-medium text-foreground underline underline-offset-2"
              onClick={() => onShowResources("")}
            >
              Go to Resources
            </button>
          </p>
        )}
      </Section>

      <p className="text-[13px] text-muted-foreground">
        New to access teams?{" "}
        <Link href={ACCESS_DOCS.accessTeams} className="font-medium text-foreground underline underline-offset-2">
          How access teams work
        </Link>
      </p>
    </>
  );
}
