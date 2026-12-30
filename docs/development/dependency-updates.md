# Dependency and harness updates

`versions.json` is the source of truth for pins that ecosystem tools cannot update:
Rust, Node, PostgreSQL, the `setup-helm` action (`helm`), OpenCode, Pi, Claude Code, `gh`,
`glab`, the Docker CLI and kubectl of the launcher (`launcher`) and the worker tools (yq, kubectl,
Helm and OpenTofu). Dependabot handles Cargo, npm,
Docker and GitHub Actions through `.github/dependabot.yml`. One weekly npm entry
at the repository root covers `apps/*` and `packages/*` through the pnpm workspace.
Separate member entries can duplicate the same manifest update without updating
the shared `pnpm-lock.yaml`, which breaks frozen installs.

## Automated review

The weekly **Dependency watch** workflow (`dependency-watch.yml`) runs
`scripts/check-updates.mjs`, which checks upstream releases and npm. It only proposes
updates within the pinned major (the launcher's kubectl: within its minor); it never edits
files. Manual runs default to dry-run.
When enabled, it opens or comments on an issue labelled `dependency-update` with the
version list and the checks that are required.

## Applying an update

1. Edit `versions.json`.
2. Run `node scripts/sync-external-versions.mjs` for the generated Dockerfile/toolchain
   pins. For the Rust, Node and Postgres images change the tag and the digest by hand. The
   check in step 3 compares the tags, not the digests: a new tag with the old digest passes,
   and Docker then takes the old image.
3. Run `node scripts/check-external-versions.mjs` and `./scripts/check-versions.sh`.
4. After a harness update, run the suites of that harness before you change an
   `ImplementationStatus` or a “tested version” note. The table under
   [Opt-in suites](testing.md#opt-in-suites) has the full commands: `opencode_instance` and
   `opencode_e2e` for OpenCode, `pi_e2e` for Pi, `claude_code_cli` and `claude_code_e2e` for
   Claude Code. The `_e2e` suites use a real model and can cost money. These tests are ignored
   by default, so a command without `-- --ignored` ends in “ok” without running one: the
   output must show the tests as passed, not as ignored. Update the docs only after that.
5. Run the normal CI: cargo fmt/clippy/test, pnpm typecheck/test/build, helm lint/template,
   `pnpm docs:check`, cargo audit.
6. Never auto-merge. A harness bump is not “available” until the real harness passed.

OpenCode, Pi and Claude Code releases can change protocol behaviour; keep the tested versions in
`docs/architecture/runtime-contract.md` and the adapter descriptors aligned.

## Accepted warnings

`cargo audit` reports `chrono` and `chrono-tz` as unmaintained informational warnings.
The decision and review date are in
[ADR 0016](../decisions/0016-chrono-dependencies.md). The audit output is copied to the CI
job summary; an actual vulnerability still fails the job.
