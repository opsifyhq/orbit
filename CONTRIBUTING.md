# Contributing to ORBIT

Thank you for helping. This page describes how a change gets from an idea to `main`.
[`AGENTS.md`](./AGENTS.md) holds the engineering rules themselves and applies to human
contributors and coding agents alike; read it before your first change.

## Before you start

- Look for an existing [issue](https://github.com/opsifyhq/orbit/issues) or open one that
  describes the problem. For anything larger than a bug fix, agree on the approach in the
  issue first.
- A decision that changes the architecture or replaces a technology needs a decision
  record in [`docs/decisions/`](./docs/decisions/README.md).
- Do not report a suspected vulnerability in a public issue. Contact the maintainers
  privately first.

## Set up

[Run ORBIT locally](./docs/development/local.md) covers the toolchain (Rust pinned in
`rust-toolchain.toml`, Node 22.18 or newer, the pnpm version pinned in `package.json`,
Docker with Compose v2) and how to run the API, a worker and the web app.

## Make the change

Work on a branch and keep one concern per pull request. The rules that most often decide
whether a change can be merged:

- **Contracts first.** Change `crates/orbit-contracts` and its documentation before an
  adapter or a handler.
- **No agent logic in the API.** `orbit-api` stores intent and publishes events; agent
  work runs on workers.
- **Permissions are enforced by the platform**, never by a prompt, and they fail closed.
- **Secrets are write-only.** They are never returned by the API, logged, put in an event
  or committed.
- **Migrations are append-only.** Add a new file in `crates/orbit-store/migrations`;
  never edit one that has been merged.
- **Errors use the envelope** `{ "error": { code, message, details, requestId } }`.
- **The web app works on a phone.** Every page must be usable at a width of 360 px and
  follow the [design system](./docs/development/design-system.md).
- **Be honest about what works.** A harness or connector is "available" only after it has
  been tested against the real thing.

## Test it

For a first pass, install dependencies with `pnpm install --frozen-lockfile`,
then run `cargo test --workspace --locked` and `pnpm --filter @orbit/web test`.
Leave `ORBIT_TEST_DATABASE_URL` unset for this pass. You can contribute without
a personal cluster, code host account or inference service.

Reproduce defects with a small local fixture. If you also supply a live test,
make it opt-in and document the inputs, effects, cleanup and evidence needed.
Use a disposable target you are authorized to change. Keep private configuration
and raw results outside the checkout, issues and PRs. In your PR, list what ran,
what was skipped and what still needs an authorized site.

Which tests a change needs is listed under "Testing expectations for a change" in
`AGENTS.md`; how to run them is in [testing](./docs/development/testing.md). At minimum,
run the checks of CI that need no cluster:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
docker compose -f deploy/compose/compose.dev.yaml up -d db   # PostgreSQL for the next line
ORBIT_TEST_DATABASE_URL=postgres://orbit:orbit@localhost:5432/orbit cargo test --workspace
./scripts/check-versions.sh
pnpm typecheck && pnpm docs:check && pnpm --filter @orbit/web test && pnpm --filter @orbit/web build
pnpm api:generate --check
cargo audit && pnpm audit --audit-level=high   # needs cargo-audit and the network
helm lint deploy/helm/orbit
```

[What CI enforces](./docs/development/testing.md#what-ci-enforces) has the full list.

After an API change, run `pnpm api:generate` and commit the regenerated
`packages/api-client/openapi.json` and `src/schema.d.ts`.

## Document it

- For anything a user or operator would notice, add a changelog fragment
  `changelog.d/<issue>.<type>.md` (type: `added`, `changed`, `deprecated`, `removed`,
  `fixed` or `security`) instead of editing [`CHANGELOG.md`](./CHANGELOG.md), so pull
  requests do not conflict. The content is the list item as it should read in the
  changelog; mark upgrade steps with **Upgrade:**. See
  [`changelog.d/README.md`](./changelog.d/README.md).
- Update the page under [`docs/`](./docs/README.md) that describes the behaviour you
  changed. A new page must be listed in `docs/navigation.yaml`; a test fails otherwise.
- Keep the phase table in `AGENTS.md` and the status table in `README.md` accurate.

## Open the pull request

Describe what changed and why, how you tested it, and anything a reviewer should look at
first. Reference the issue. A pull request is merged when CI is green and a maintainer
has approved it.

By contributing you agree that your contribution is licensed under the
[Apache License 2.0](./LICENSE).
