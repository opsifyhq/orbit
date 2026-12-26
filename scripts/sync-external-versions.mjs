#!/usr/bin/env node
// Apply versions.json to the deterministic pins. Intentionally does not rewrite Rust,
// Node or Postgres image digests/tags: a digest must come from the registry, so those remain
// checked (not generated) and are reviewed with the update.
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const versions = JSON.parse(readFileSync(resolve(root, "versions.json"), "utf8"));
const path = (name) => resolve(root, name);
const update = (name, replacer) => {
  const before = readFileSync(path(name), "utf8");
  const after = replacer(before);
  if (after !== before) {
    writeFileSync(path(name), after);
    console.log(`updated ${name}`);
  }
};
const replaceArg = (text, name, value) =>
  text.replace(new RegExp(`ARG ${name}=[^\\n]+`), `ARG ${name}=${value}`);

for (const file of ["deploy/docker/worker-opencode.Dockerfile", "deploy/docker/worker-pi.Dockerfile"]) {
  update(file, (text) => {
    let next = replaceArg(text, "GH_VERSION", versions.gh.version);
    next = replaceArg(next, "GH_SHA256", versions.gh.sha256);
    next = replaceArg(next, "GH_SHA256_ARM64", versions.gh.sha256Arm64);
    next = replaceArg(next, "GLAB_VERSION", versions.glab.version);
    next = replaceArg(next, "GLAB_SHA256", versions.glab.sha256);
    next = replaceArg(next, "GLAB_SHA256_ARM64", versions.glab.sha256Arm64);
    return next;
  });
}
update("deploy/docker/worker-opencode.Dockerfile", (text) => {
  let next = replaceArg(text, "OPENCODE_VERSION", versions.opencode.version);
  next = replaceArg(next, "OPENCODE_SHA256", versions.opencode.sha256);
  return replaceArg(next, "OPENCODE_SHA256_ARM64", versions.opencode.sha256Arm64);
});
update("deploy/docker/worker-pi.Dockerfile", (text) =>
  text.replace(/@earendil-works\/pi-coding-agent@[0-9.]+/, `@earendil-works/pi-coding-agent@${versions.pi}`),
);
update("deploy/docker/worker-claude.Dockerfile", (text) =>
  text.replace(/@anthropic-ai\/claude-code@[0-9.]+/, `@anthropic-ai/claude-code@${versions.claudeCode}`),
);
update("deploy/docker/launcher.Dockerfile", (text) => {
  let next = replaceArg(text, "DOCKER_VERSION", versions.launcher.docker.version);
  next = replaceArg(next, "KUBECTL_VERSION", `v${versions.launcher.kubectl.version}`);
  for (const [slug, pin] of Object.entries(versions.launcher)) {
    const name = slug.toUpperCase();
    next = replaceArg(next, `${name}_SHA256`, pin.sha256);
    next = replaceArg(next, `${name}_SHA256_ARM64`, pin.sha256Arm64);
  }
  return next;
});
update("deploy/docker/worker-tools.Dockerfile", (text) => {
  let next = text;
  for (const [slug, pin] of Object.entries(versions.workerTools)) {
    const name = slug.toUpperCase();
    next = replaceArg(next, `${name}_VERSION`, pin.version);
    next = replaceArg(next, `${name}_SHA256_AMD64`, pin.sha256.amd64);
    next = replaceArg(next, `${name}_SHA256_ARM64`, pin.sha256.arm64);
  }
  return next;
});
update("crates/orbit-contracts/src/tools.rs", (text) => {
  let next = text;
  for (const [slug, pin] of Object.entries(versions.workerTools)) {
    next = next.replace(
      new RegExp(`(CatalogWorkerTool \\{\\s*slug: "${slug}",[^}]*?version: ")[^"]+(")`),
      `$1${pin.version}$2`,
    );
  }
  return next;
});
update("rust-toolchain.toml", (text) =>
  text.replace(/channel = "[^"]+"/, `channel = "${versions.rust}"`),
);
