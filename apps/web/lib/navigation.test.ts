import assert from "node:assert/strict";
import { readdirSync } from "node:fs";
import { test } from "node:test";

import { BUILTIN_ROLE_PERMISSIONS } from "./access.ts";
import {
  NAV_ENTRIES,
  ACCOUNT_PAGES,
  commandCursor,
  entryHref,
  isWorkPath,
  locate,
  mobilePrimaryFor,
  navEntriesFor,
  pageNameAt,
  searchPagesFor,
  shellReads,
  tabsFor,
  waitingOn,
} from "./navigation.ts";
import { settingsHashTarget } from "./settings-links.ts";

const { owner, admin, operator, viewer } = BUILTIN_ROLE_PERMISSIONS;
const labels = (permissions: readonly string[] | undefined) => navEntriesFor(permissions).map((entry) => entry.label);
const tabs = (path: string, permissions: readonly string[]) =>
  tabsFor(path, permissions)?.entry.pages.map((page) => page.tab ?? page.label);

test("the menu has seven entries, and Review only for a role that decides", () => {
  const all = ["Overview", "Executions", "Review", "Agents", "Connections", "Settings", "Documentation"];
  assert.deepEqual(labels(owner), all);
  assert.deepEqual(labels(admin), all);
  const withoutReview = all.filter((label) => label !== "Review");
  assert.deepEqual(labels(operator), withoutReview);
  assert.deepEqual(labels(viewer), withoutReview);
  // Not known yet: nothing appears that may have to vanish.
  assert.deepEqual(labels(undefined), ["Overview", "Documentation"]);
});

test("tabs hold only the pages a role can open", () => {
  assert.deepEqual(tabs("/settings", owner), [
    "Workers", "Access", "General", "Sign-in", "License and installation", "Audit log",
  ]);
  assert.deepEqual(tabs("/settings", admin), ["Workers", "Access", "General", "License and installation", "Audit log"]);
  assert.deepEqual(tabs("/settings", viewer), ["Workers", "Access", "General", "License and installation"]);
  assert.deepEqual(tabs("/changes", owner), ["Approvals", "Changes"]);
  // A role without Review still opens Changes by its address, without tabs.
  assert.equal(tabs("/changes", viewer), undefined);
});

test("Settings opens on Workers only for a role that manages them", () => {
  const opens = (permissions: readonly string[], id = "settings") =>
    navEntriesFor(permissions).find((entry) => entry.id === id)?.href;
  assert.equal(opens(owner), "/workers");
  for (const role of [admin, operator, viewer]) assert.equal(opens(role), "/settings");
  // A custom role that cannot read General gets the first page it can open.
  assert.equal(opens(["harnesses:read"]), "/workers");
  assert.equal(opens(["agents:read"]), undefined);
  assert.equal(opens(viewer, "executions"), "/executions");
});

test("every page belongs to one entry, the longest address first", () => {
  const cases: [string, string, string][] = [
    ["/", "overview", "/"],
    ["/executions/abc", "executions", "/executions"],
    ["/agent-teams/runs", "executions", "/agent-teams/runs"],
    ["/agent-teams/runs/abc", "executions", "/agent-teams/runs"],
    ["/agent-teams/abc/edit", "agents", "/agent-teams"],
    ["/composer", "agents", "/agents"],
    ["/skills/new", "agents", "/skills"],
    ["/changes/abc", "review", "/changes"],
    ["/models/abc/edit", "connections", "/models"],
    ["/environments/abc", "settings", "/workers"],
    ["/harnesses", "settings", "/workers"],
    ["/access/people/abc", "settings", "/access"],
    ["/settings/auto-mode", "settings", "/settings"],
    ["/settings/sign-in", "settings", "/settings/sign-in"],
    ["/documentation/guide/agents", "help", "/documentation"],
  ];
  for (const [path, entry, page] of cases) {
    const here = locate(path);
    assert.equal(here?.entry.id, entry, path);
    assert.equal(here?.page.href, page, path);
  }
  for (const path of ["/work", "/work/github", "/account", "/nowhere", "/agentsx"]) assert.equal(locate(path), undefined, path);
});

test("tabs show on the pages themselves, not on one agent, run or editor", () => {
  for (const path of ["/skills", "/agent-teams/runs", "/access/roles", "/environments", "/logs"]) {
    assert.ok(tabsFor(path, owner), path);
  }
  for (const path of ["/", "/agents/abc", "/agents/new", "/environments/new", "/settings/auto-mode", "/access/teams/abc", "/documentation"]) {
    assert.equal(tabsFor(path, owner), undefined, path);
  }
});

test("every top-level page of the app has a place in the menu, or a reason not to", () => {
  const elsewhere = new Set(["account", "api", "auth", "login", "no-access", "teams", "work"]);
  const folders = readdirSync(new URL("../app/", import.meta.url), { withFileTypes: true })
    .filter((item) => item.isDirectory())
    .map((item) => item.name);
  for (const folder of folders) assert.ok(elsewhere.has(folder) || locate(`/${folder}`), folder);
});

test("search finds every page by its own name", () => {
  const found = searchPagesFor(owner).map(({ page }) => page.label);
  for (const name of [
    "Overview", "Executions", "Team runs", "Schedules", "Your account", "API tokens", "Approvals", "Changes", "Agents", "Agent teams", "Skills", "Connections",
    "Model providers", "Notifications", "Workers", "Harnesses", "Worker variables", "Access", "General settings",
    "Sign-in", "License and installation", "Audit log", "Documentation",
  ]) assert.equal(found.filter((label) => label === name).length, 1, name);
  assert.ok(!searchPagesFor(viewer).some(({ page }) => page.label === "Audit log"));
});

test("page names keep the page's own name", () => {
  assert.equal(pageNameAt("/harnesses"), "Harnesses");
  assert.equal(pageNameAt("/environments/abc"), "Worker variables");
  assert.equal(pageNameAt("/access"), "People");
  assert.equal(pageNameAt("/access/teams"), "Access teams");
  assert.equal(pageNameAt("/access/roles"), "Roles");
  assert.equal(pageNameAt("/settings/auto-mode"), "Auto mode");
  assert.equal(pageNameAt("/settings/self-learning"), "Self-learning");
  assert.equal(pageNameAt("/schedules"), "Schedules");
  assert.equal(pageNameAt("/work/github"), "Start work");
  assert.equal(pageNameAt("/account"), "Your account");
  assert.equal(pageNameAt("/nowhere"), undefined);
});

test("the phone bar holds four places for built-in roles and hides restricted places while loading", () => {
  assert.deepEqual(mobilePrimaryFor(owner), ["overview", "executions", "review", "agents"]);
  assert.deepEqual(mobilePrimaryFor(operator), ["overview", "executions", "agents", "work"]);
  assert.deepEqual(mobilePrimaryFor(viewer), ["overview", "executions", "agents", "connections"]);
  assert.deepEqual(mobilePrimaryFor(undefined), ["overview"]);
});

test("Review counts both queues and each tab its own", () => {
  const signals = { pendingApprovals: 2, pendingChanges: 3, runningExecutions: 5, queuedExecutions: 1, noWorkerOnline: false };
  assert.equal(waitingOn(["/approvals", "/changes"], signals), 5);
  assert.equal(waitingOn(["/changes"], signals), 3);
  assert.equal(waitingOn(["/executions"], signals), 0);
});

test("Review opens where something waits", () => {
  const review = navEntriesFor(owner).find((entry) => entry.id === "review")!;
  const at = (pendingApprovals: number, pendingChanges: number) =>
    entryHref(review, { pendingApprovals, pendingChanges, runningExecutions: 0, queuedExecutions: 0, noWorkerOnline: false });
  assert.equal(at(0, 0), "/approvals");
  assert.equal(at(1, 2), "/approvals");
  assert.equal(at(0, 2), "/changes");
});

test("old settings links lead to a page that exists", () => {
  assert.equal(settingsHashTarget("sso"), "/settings/sign-in");
  assert.equal(settingsHashTarget("platform"), "/settings/installation");
  assert.equal(settingsHashTarget("tokens"), "/account#tokens");
  assert.equal(settingsHashTarget("general"), undefined);
  assert.equal(settingsHashTarget("constructor"), undefined);
});

test("entry ids and page addresses are unique", () => {
  const ids = NAV_ENTRIES.map((entry) => entry.id);
  const hrefs = NAV_ENTRIES.flatMap((entry) => entry.pages.map((page) => page.href));
  assert.equal(new Set(ids).size, ids.length);
  assert.equal(new Set(hrefs).size, hrefs.length);
});

test("search finds the page for the words people use", () => {
  const found = (word: string) =>
    [...NAV_ENTRIES.flatMap((entry) => entry.pages), ...ACCOUNT_PAGES]
      .filter((page) => `${page.label} ${page.keywords ?? ""}`.toLowerCase().includes(word))
      .map((page) => page.href);
  assert.ok(found("approve").includes("/approvals"));
  assert.ok(found("rename").includes("/agents"));
  assert.ok(found("budget").includes("/agents"));
  assert.ok(found("password").includes("/account"));
  assert.ok(found("password").includes("/settings/sign-in"));
});

test("Down on empty search keeps the first result ready for Enter when it arrives", () => {
  const waiting = commandCursor(0 + 1, 0);
  assert.equal(waiting, 0);
  const results = ["first", "second"];
  const cursor = commandCursor(waiting, results.length);
  assert.equal(results[cursor], "first");
  assert.equal(commandCursor(cursor - 1, results.length), 0);
  assert.equal(commandCursor(cursor + 1, results.length), 1);
  assert.equal(commandCursor(2, results.length), 1);
  assert.equal(commandCursor(1, 1), 0);
});

test("incident review belongs to Review and needs both administration and audit access", () => {
  const path = "/work/kubernetes/incidents";
  const found = (permissions: readonly string[] | undefined, role?: string) =>
    searchPagesFor(permissions, role).some(({ page }) => page.href === path);
  for (const role of ["owner", "admin"]) {
    assert.ok(found(["audit:read"], role));
    assert.equal(tabsFor(path, admin, role)?.entry.id, "review");
    assert.equal(found([], role), false);
    assert.equal(found(undefined, role), false);
  }
  for (const role of ["viewer", "operator", "auditor", undefined]) {
    assert.equal(found(["*"], role), false);
    assert.equal(tabsFor(path, owner, role), undefined);
  }
  for (const href of [path, path + "/id"]) {
    assert.equal(locate(href)?.entry.id, "review");
    assert.equal(isWorkPath(href), false);
    assert.equal(pageNameAt(href), "Incident review");
  }
  assert.equal(isWorkPath("/work/kubernetes"), true);
});

test("custom roles see only accessible pages in menus, tabs and search", () => {
  const agentReader = ["agents:read"];
  assert.deepEqual(labels(agentReader), ["Overview", "Schedules", "Agents", "Documentation"]);
  assert.deepEqual(tabs("/agents", agentReader), ["Agents", "Skills"]);
  assert.deepEqual(searchPagesFor(agentReader).map(({ page }) => page.href),
    ["/", "/schedules", "/agents", "/skills", "/documentation", "/account", "/account#tokens"]);
  const paths = (grant: string) => searchPagesFor([grant]).map(({ page }) => page.href);
  assert.ok(paths("providers:read").includes("/models"));
  assert.ok(!paths("providers:read").includes("/connections"));
  assert.ok(paths("settings:read").includes("/environments"));
  assert.ok(!paths("harnesses:read").includes("/environments"));
  assert.ok(paths("harnesses:read").includes("/harnesses"));
  assert.ok(paths("members:read").includes("/access"));
  assert.ok(!paths("approvals:decide").includes("/changes"));
  assert.ok(paths("approvals:decide").includes("/approvals"));
});

test("shell queries wait for grants and disable again on role changes", () => {
  for (const permissions of [undefined, [], ["audit:read"]]) {
    assert.ok(Object.values(shellReads(permissions)).every((allowed) => !allowed));
  }
  assert.ok(Object.values(shellReads(viewer)).every(Boolean));
  assert.ok(Object.values(shellReads(["*"])).every(Boolean));
  assert.deepEqual(shellReads(["agents:read"]), {
    agents: true, executions: false, harnesses: false, connections: false,
    providers: false, settings: false, activity: false, setup: false,
  });
  const limited = shellReads(["agents:read", "executions:read"]);
  assert.equal(limited.activity, true);
  assert.equal(limited.setup, false);
});
