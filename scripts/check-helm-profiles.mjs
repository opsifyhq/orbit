// Exercise the public matrix without printing rendered Secrets.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const read = path => readFileSync(root + path, "utf8");
const chart = "deploy/helm/orbit";
const doc = read(chart + "/README.md");
const workflow = read(".github/workflows/ci.yml").split("  helm:\n")[1]?.split("\n  # ---")[0];
const version = JSON.parse(read("package.json")).version;
for (const field of ["version", "appVersion"]) {
  assert.ok(read(chart + "/Chart.yaml").split("\n").some(line => line.replaceAll('"', "") === field + ": " + version), field + " differs from " + version);
}
const rows = JSON.parse(read("deploy/offline/bill-of-materials.json")).dependencies;
const matrix = doc.split("<!-- profiles:start -->")[1]?.split("<!-- profiles:end -->")[0];
assert.ok(matrix && doc.includes("<!-- profiles:end -->"), "Missing profile table");
const seen = [];
for (const row of matrix.split("\n").filter(line => line.startsWith("| P"))) {
  const [, id, kube, file, overrides, workloads, refs] = row.split("|").map(s => s.trim());
  seen.push(id);
  assert.match(kube, /^1\.\d+\.0$/);
  assert.ok(workflow.includes(kube), "Missing CI target " + kube);
  assert.match(file, /^values[-.a-z]*\.yaml$/);
  assert.ok(file === "values-namespace.yaml" || workflow.includes(file), "Missing CI values " + file);
  for (const ref of refs.split(" ")) assert.ok(rows.some(x => x.id === ref), "Missing dependency " + ref);
  const args = ["template", "orbit", chart, "-n", "orbit", "--kube-version", kube, "-f", chart + "/" + file];
  if (overrides !== "-") args.push("--set", overrides);
  const out = execFileSync("helm", args, { cwd: root, encoding: "utf8", stdio: ["ignore","pipe","inherit"] });
  const deployments = [...out.matchAll(/^kind: Deployment\nmetadata:\n  name: orbit-([^\n]+)/gm)].map(m => m[1]).sort();
  assert.deepEqual(deployments, workloads.split(" ").sort(), id);
  if (id === "P5") {
    const allowed = new Set(["Secret", "ServiceAccount", "PersistentVolumeClaim", "Deployment", "Service"]);
    for (const [, kind] of out.matchAll(/^kind: (.+)$/gm)) assert.ok(allowed.has(kind), "unexpected kind " + kind);
  }
  const launcher = deployments.includes("launcher");
  assert.equal(/^kind: ValidatingAdmissionPolicy$/m.test(out), launcher, id + " admission");
  assert.equal(/^kind: ValidatingAdmissionPolicyBinding$/m.test(out), launcher, id + " binding");
  console.log(id, version, kube, deployments.join(", "));
}
assert.deepEqual(seen, ["P1","P2","P3","P4","P5"]);
