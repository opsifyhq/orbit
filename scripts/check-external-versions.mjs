// Keep manual pins aligned with versions.json. Dependabot handles crates/npm/actions;
// this covers the Rust toolchain and base image, Node/Postgres images (tags, not digests) and the harness/release binaries.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const read = (path) => readFileSync(resolve(root, path), "utf8");
const versions = JSON.parse(read("versions.json"));
const failures = [];
const expect = (name, actual, wanted) => {
  if (actual !== wanted) failures.push(`${name}: found ${actual ?? "missing"}, expected ${wanted}`);
};
const match = (text, re) => re.exec(text)?.[1];
const arg = (text, name) => match(text, new RegExp(`ARG ${name}=([^\\s]+)`));

const toolchain = match(read("rust-toolchain.toml"), /channel = "([^"]+)"/);
expect("rust-toolchain.toml", toolchain, versions.rust);

for (const file of ["deploy/docker/worker-opencode.Dockerfile", "deploy/docker/worker-pi.Dockerfile"]) {
  const text = read(file);
  expect(`${file} GH_VERSION`, arg(text, "GH_VERSION"), versions.gh.version);
  expect(`${file} GH_SHA256`, arg(text, "GH_SHA256"), versions.gh.sha256);
  expect(`${file} GH_SHA256_ARM64`, arg(text, "GH_SHA256_ARM64"), versions.gh.sha256Arm64);
  expect(`${file} GLAB_VERSION`, arg(text, "GLAB_VERSION"), versions.glab.version);
  expect(`${file} GLAB_SHA256`, arg(text, "GLAB_SHA256"), versions.glab.sha256);
  expect(`${file} GLAB_SHA256_ARM64`, arg(text, "GLAB_SHA256_ARM64"), versions.glab.sha256Arm64);
}
const launcher = read("deploy/docker/launcher.Dockerfile");
expect("launcher DOCKER_VERSION", arg(launcher, "DOCKER_VERSION"), versions.launcher.docker.version);
expect("launcher KUBECTL_VERSION", arg(launcher, "KUBECTL_VERSION"), `v${versions.launcher.kubectl.version}`);
for (const [slug, pin] of Object.entries(versions.launcher)) {
  const name = slug.toUpperCase();
  expect(`launcher ${name}_SHA256`, arg(launcher, `${name}_SHA256`), pin.sha256);
  expect(`launcher ${name}_SHA256_ARM64`, arg(launcher, `${name}_SHA256_ARM64`), pin.sha256Arm64);
}
const tools = read("deploy/docker/worker-tools.Dockerfile");
for (const [slug, pin] of Object.entries(versions.workerTools)) {
  const name = slug.toUpperCase();
  expect(`worker-tools ${name}_VERSION`, arg(tools, `${name}_VERSION`), pin.version);
  for (const arch of ["amd64", "arm64"]) {
    const key = `${name}_SHA256_${arch.toUpperCase()}`;
    expect(`worker-tools ${key}`, arg(tools, key), pin.sha256[arch]);
  }
}
const catalog = read("crates/orbit-contracts/src/tools.rs");
for (const [slug, pin] of Object.entries(versions.workerTools)) {
  const entry = new RegExp(`CatalogWorkerTool \\{\\s*slug: "${slug}",[^}]*?version: "([^"]+)"`).exec(catalog)?.[1];
  expect(`WORKER_TOOL_CATALOG ${slug}`, entry, pin.version);
}
const opencode = read("deploy/docker/worker-opencode.Dockerfile");
expect("OpenCode version", arg(opencode, "OPENCODE_VERSION"), versions.opencode.version);
expect("OpenCode SHA256", arg(opencode, "OPENCODE_SHA256"), versions.opencode.sha256);
expect("OpenCode SHA256 (arm64)", arg(opencode, "OPENCODE_SHA256_ARM64"), versions.opencode.sha256Arm64);
const pi = read("deploy/docker/worker-pi.Dockerfile");
expect(
  "Pi npm package",
  match(pi, /@earendil-works\/pi-coding-agent@([0-9.]+)/),
  versions.pi,
);
expect(
  "Claude Code npm package",
  match(read("deploy/docker/worker-claude.Dockerfile"), /@anthropic-ai\/claude-code@([0-9.]+)/),
  versions.claudeCode,
);

for (const file of ["deploy/docker/web.Dockerfile", "deploy/docker/worker-pi.Dockerfile", "deploy/docker/worker-claude.Dockerfile"]) {
  const node = match(read(file), /FROM node:([^@\s]+)/);
  if (!node?.startsWith(`${versions.node}-`)) {
    failures.push(`${file}: Node ${node ?? "missing"} does not start with ${versions.node}-`);
  }
}
const rust = versions.rust.split(".").slice(0, 2).join(".");
for (const file of ["deploy/docker/api.Dockerfile", "deploy/docker/launcher.Dockerfile", "deploy/docker/worker.Dockerfile"]) {
  expect(`${file} Rust image`, match(read(file), /FROM rust:([0-9.]+)-/), rust);
}
for (const file of ["deploy/compose/compose.yaml", "deploy/compose/compose.dev.yaml", "deploy/helm/orbit/values.yaml"]) {
  const postgres = match(read(file), /image:\s*postgres:([^@\s]+)/);
  if (postgres !== `${versions.postgres}-alpine`) {
    failures.push(`${file}: Postgres ${postgres ?? "missing"} is not ${versions.postgres}-alpine`);
  }
}
const ci = read(".github/workflows/ci.yml");
const helm = match(ci, /azure\/setup-helm@[0-9a-f]+ # (v[0-9.]+)/);
if (helm !== `v${versions.helm}`) failures.push(`CI Helm action: ${helm ?? "missing"}, expected v${versions.helm}`);

if (failures.length) {
  console.error("External version drift:");
  for (const failure of failures) console.error(`  ${failure}`);
  process.exit(1);
}
console.log(`External versions match versions.json (${failures.length} problems).`);
