import assert from "node:assert/strict";
import { test } from "node:test";
import {
  agentHasCodeHost,
  issueSources,
  showsRepositoryField,
  teamAgentIds,
  teamHasCodeHost,
} from "./code-host.ts";

const spec = (...slugs: string[]) => ({ connectors: slugs.map((connector) => ({ connector })) });

test("an agent has a code host only with a GitHub or GitLab connector", () => {
  assert.equal(agentHasCodeHost(undefined), undefined);
  assert.equal(agentHasCodeHost({}), false);
  assert.equal(agentHasCodeHost(spec("telegram", "kubernetes")), false);
  assert.equal(agentHasCodeHost(spec("telegram", "github")), true);
  assert.equal(agentHasCodeHost(spec("gitlab")), true);
});

test("a team's agents are its listed agents and its workflow steps, each once", () => {
  assert.deepEqual(teamAgentIds(undefined), []);
  assert.deepEqual(
    teamAgentIds({ steps: [{ agentId: "a" }, { agentId: "" }], workflow: { nodes: [{ agentId: "b" }, { agentId: "a" }] } }),
    ["a", "b"],
  );
});

test("a team has a code host when one agent does", () => {
  const definition = { steps: [{ agentId: "a" }, { agentId: "b" }] };
  assert.equal(teamHasCodeHost({ definition, memberSpecs: [spec("telegram"), spec("github")], connections: [] }), true);
  assert.equal(teamHasCodeHost({ definition, memberSpecs: [spec("telegram"), spec()], connections: [] }), false);
  // One agent with a code host is enough, also while another is still loading.
  assert.equal(teamHasCodeHost({ definition, memberSpecs: [undefined, spec("gitlab")], connections: undefined }), true);
});

test("a team is not known while an agent that could decide it is loading", () => {
  const definition = { steps: [{ agentId: "a" }, { agentId: "b" }] };
  assert.equal(teamHasCodeHost({ definition, memberSpecs: [spec("telegram"), undefined], connections: [] }), undefined);
  assert.equal(teamHasCodeHost({ definition: undefined, memberSpecs: [], connections: [] }), undefined);
});

test("a team set up for code, or with its own code host connection, has a code host", () => {
  assert.equal(teamHasCodeHost({ definition: { repository: "acme/site" }, memberSpecs: [undefined], connections: undefined }), true);
  const definition = { steps: [{ agentId: "a" }], connectionIds: ["c1"] };
  const connections = [{ id: "c1", connectorSlug: "gitlab" }, { id: "c2", connectorSlug: "github" }];
  assert.equal(teamHasCodeHost({ definition, memberSpecs: [spec()], connections }), true);
  assert.equal(teamHasCodeHost({ definition, memberSpecs: [spec()], connections: [{ id: "c1", connectorSlug: "telegram" }] }), false);
  // Another team's GitHub connection does not count.
  assert.equal(teamHasCodeHost({ definition: { connectionIds: ["c9"] }, memberSpecs: [], connections }), false);
  // Its own connections are not loaded yet: not known.
  assert.equal(teamHasCodeHost({ definition, memberSpecs: [spec()], connections: undefined }), undefined);
});

test("the Repository field shows with a code host, or when it holds a value", () => {
  assert.equal(showsRepositoryField("", true), true);
  assert.equal(showsRepositoryField("", false), false);
  // Not known yet: hidden, so it does not flash in and out.
  assert.equal(showsRepositoryField("", undefined), false);
  assert.equal(showsRepositoryField("  ", undefined), false);
  // A value is never hidden, whatever the connections say: it would be submitted unseen.
  assert.equal(showsRepositoryField("acme/site", false), true);
  assert.equal(showsRepositoryField("acme/site", undefined), true);
});

test("an issue entry is offered per code host the organization has a connection for", () => {
  assert.deepEqual(issueSources(undefined), { github: false, gitlab: false });
  assert.deepEqual(issueSources([{ connectorSlug: "telegram" }]), { github: false, gitlab: false });
  assert.deepEqual(issueSources([{ connectorSlug: "gitlab" }]), { github: false, gitlab: true });
  assert.deepEqual(issueSources([{ connectorSlug: "gitlab" }, { connectorSlug: "github" }]), { github: true, gitlab: true });
});
