# Disconnected Kubernetes reference profile

This page is the inventory for running ORBIT on a cluster with no route to the internet,
with a self-managed GitLab and an internal inference endpoint (#705, tracker #693).

**Status: defined, not observed.** Every row below was read in the code or shown by a
render of the chart. Nothing has been installed or run on a disconnected cluster yet.
ORBIT is not supported in this configuration until the blocking rows are closed and the
tests on this page have passed on such a cluster.

## The files

| File | Purpose |
|---|---|
| `deploy/offline/bill-of-materials.json` | The inventory: topology, images, pinned components, build inputs, every dependency with its class, owner and test, the tests and the export boundary. The tables on this page are generated from it. |
| `deploy/helm/orbit/values-offline.example.yaml` | The chart values of the reference profile, with placeholder hosts. |
| `scripts/offline-bom.mjs` | Keeps the two files, the Dockerfiles and this page in step, and checks an evidence summary against the export boundary. |
| `deploy/offline/evidence-summary.example.json` | The format of the one thing that may leave a site: a redacted summary of a test. The values are made up. |

```bash
node scripts/offline-bom.mjs            # inventory against its sources; part of pnpm docs:check
node scripts/offline-bom.mjs render     # render the profile with helm and check the result
node scripts/offline-bom.mjs resolve    # the inventory with every version filled in
node scripts/offline-bom.mjs summary <file> --site-values <file>   # a summary against the export boundary
node scripts/offline-bom.mjs write      # regenerate the tables below after editing the inventory
```

The inventory stores no version numbers. Each image and component points at the file that
pins it (`versions.json`, the chart or a Dockerfile), and `resolve` fills them in for the
commit it runs on. That output is the versioned bill of materials of a release.

The checks fail when:

- a Dockerfile gains a base image, a download host, a global package or a pinned
  component that the inventory does not list, or a base image loses its digest;
- a render of the profile names an image outside the placeholder registry, a URL outside
  the placeholder domain, or an address outside the documentation range;
- the images the chart renders differ from the ones the inventory lists;
- a launched Job would miss the registry, the tag, the pull secret or the CA bundle;
- a row has no owner or test, or claims to be observed without a record;
- this page no longer matches the inventory.

Three negative cases run with the render, so the check is known to detect what it looks
for: `imageRegistry` on its own leaves PostgreSQL and NATS on their public names, the
NATS pod has the pull secret (it had none before #706), and the chart's default worker
policy allows every public address.

## Connected preparation and the boundary

Work is split in two, and only the first part may touch the internet:

1. **Connected preparation.** On a connected machine, build or pull every image, verify
   it, and write the images, the chart archive and the resolved inventory into one
   bundle (#706). The hosts this step needs are in the preparation table.
2. **Inside the boundary.** The bundle is carried in and imported into the site registry.
   From then on nodes pull from that registry only, and workloads reach only the
   services in the topology table.

The commands for both parts are in [The bundle](#the-bundle).

Public GitHub is a separate, connected configuration. It is not part of this profile, and
a pass here says nothing about it.

## The bundle

`scripts/offline-bundle.mjs` makes, checks and imports the bundle. It needs Node.js,
`tar`, and for export and import Docker and Helm. It never pulls an image and calls no
host but the local Docker daemon and, on import, the site registry.

```bash
# Connected side: every image the profile runs must already be in the local image
# store for the site's platform (docker pull --platform linux/amd64 ...).
node scripts/offline-bundle.mjs export --out orbit-bundle --platform linux/amd64

# Either side, no network: checksums, every image's content against its digest and
# platform, and no moving tag.
node scripts/offline-bundle.mjs verify orbit-bundle

# Inside the boundary: verify, load, tag and push to the site registry. Fails when the
# registry stores an image under another digest. Writes the values that pin the chart.
node scripts/offline-bundle.mjs import orbit-bundle --registry registry.site.example/orbit \
  --values-out values-site-images.yaml

# Before installing: render the chart from the bundle with the site values and refuse
# any image that is not from the site registry, has no digest or is not the bundle's.
node scripts/offline-bundle.mjs verify orbit-bundle --registry registry.site.example/orbit \
  --values deploy/helm/orbit/values-offline.example.yaml --values values-site-images.yaml
```

The bundle holds:

- `images/<name>.tar`: one OCI image layout per image, for one platform, as
  `docker save --platform` writes it.
- `chart/orbit-<version>.tgz`: the chart archive.
- `profile/`: the inventory, the profile values and this page.
- `licenses/`: the repository's licence.
- `manifest.json`: each image's name, source, tag, platform and digest.
- `sbom.cdx.json`: a CycloneDX list declared from the inventory.
- `provenance.json`: commit, tool versions and sources.
- `SHA256SUMS`: every other file.

`verify` catches damage and an edit that leaves the bundle inconsistent. All its
references are inside the bundle, so someone who rewrites the images, the manifest and
`SHA256SUMS` together passes it. Export prints the SHA-256 of `SHA256SUMS`. Carry that
value separately, for example in the change ticket, and give it to `verify` and `import`
as `--expect`; both then refuse a bundle whose `SHA256SUMS` differs.

An image's identity is the digest of its platform manifest. On import, Docker pushes that
manifest, and the import refuses to go on if the registry reports another digest. The
generated values set `images.requireDigest` and `images.allowedPrefixes`. Every image the
chart renders, and the tools image the launcher starts, then carries the bundle's digest.
The launcher's admission policy refuses a worker pod whose image is from elsewhere or has
no digest. Worker profiles are created on site with the image under the site registry
and the tag `<version>@sha256:<digest>`; the generated values list them.

What is shown, and what is not:

| Part | State |
| --- | --- |
| Chart: digests, `requireDigest`, NATS pull secret, admission rules | Rendered; the connected values files render the same images as before |
| Refusing a changed, missing or extra file, an image whose content is not its digest, a changed layer, another platform, a missing image, a moving tag, an image from another registry or without the bundle's digest | Tested with fixture bundles (`scripts/offline-bundle.test.mjs`) |
| Export, verify and a refused platform with real Docker archives | Run on this machine with linux/arm64 images, for two of the seven images |
| A full linux/amd64 bundle | Not made: the images were not in the local store, and fetching them was not done |
| Import into a registry, digests after a push, re-import, private pull credentials, pulls only from the mirror, empty node caches | Not observed: no site registry or cluster was used |
| SBOM | Declared from the inventory, not a scan of the image contents |
| Provenance | Unsigned: it records how the bundle was made and proves nothing. `--expect` is the only check that does not trust the bundle itself |
| Licence notices of the third-party software in the images | Not collected; only the repository's licence is included |

## Network and trust

The profile sets `outbound.mode: allowlist`. ORBIT's own requests then go only to the
hosts in `outbound.allowedHosts`, and NetworkPolicy holds the rest.

| Layer | What it refuses | Where it runs |
|---|---|---|
| Application check | Any host not listed by name or inside a listed range: a public address, an internal one nobody listed, and a default such as `https://gitlab.com/api/v4`. Addresses that are never allowed (cloud metadata) stay refused even inside a listed range. | API and every worker. The launcher hands `ORBIT_OUTBOUND_*` to each worker it starts and refuses a worker profile that sets them. |
| Save-time check | A connection that leaves out a URL whose manifest default is not listed (GitHub `baseUrl` and `cloneBaseUrl`, GitLab `baseUrl` and `cloneBaseUrl`, X `baseUrl`, Kubernetes `apiServer`). A provider whose endpoint does not pass, Anthropic's default included. The 422 names the field. A Kubernetes connection with a kubeconfig credential ignores `apiServer` but is still asked for it: set it to the cluster's address, or list `kubernetes.default.svc`. | API, on create, update and import |
| Run-time provider check | A platform provider whose endpoint is off the list, checked when each run's model is resolved. This catches providers saved before the mode was switched. | API, before the worker gets the run |
| Git | A repository URL off the list, before clone or push. Git follows no redirect. | Worker |
| Redirects | A redirect to another host, to another port (except from http to https) or from https to http is returned, not followed. This also holds in open mode. For a connector write or a notification only a 307 or 308 is followed, because any other redirect turns the write into a read. | Every guarded client |
| NetworkPolicy | Everything else in the pods. The chart refuses allowlist mode without it, with an empty list, or with a worker rule for `0.0.0.0/0` or `::/0`. | Cluster CNI |
| DNS | `networkPolicy.dns.to` limits port 53 in every chart policy to the named resolvers. The profile names the cluster DNS. | Cluster CNI |
| Launcher and web app | With `networkPolicy.launcher.restrictEgress` the launcher reaches DNS and the Kubernetes API server only. With `networkPolicy.web.restrictEgress` the web app reaches DNS, orbit-api and the identity provider only. | Cluster CNI |

These requests are outside the application check, so only NetworkPolicy and the site
firewall keep them inside:
- **Model calls:** made by the harness. The save-time check keeps a provider's endpoint
  on the list. A harness-managed provider names no endpoint ORBIT can see.
- **Agent traffic:** tools and anything else the agent runs.
- **Git after the check:** the name is resolved again when git connects.
- **Operator-set endpoints:** the identity provider, `ORBIT_API_URL` and the launcher URL.

A connection saved before the mode was switched is not checked again until it is
edited. When it is used, the application check refuses it. A platform provider is
checked before every run.

Trust:
- **One bundle for every workload:** the bundle comes from `caCertificates` and is
  mounted into the API, the workers, the web app and orbit-mcp. Launched Jobs receive it
  through `ORBIT_CA_SECRET_NAME`.
- **Who reads it:**
  - ORBIT's HTTPS clients read `SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE` and
    `NODE_EXTRA_CA_CERTS`. A certificate in the bundle that cannot be read is left out with
    a warning in the log; the others count.
  - Git reads `GIT_SSL_CAINFO` in launched Jobs.
  - Node reads `NODE_EXTRA_CA_CERTS`.
- **No setting turns off verification.** A case-insensitive search of the Rust, web,
  script, chart and Docker sources for `insecure`, `accept_invalid`, `danger`,
  `skip…verify`, `rejectUnauthorized`, `GIT_SSL_NO_VERIFY` and
  `NODE_TLS_REJECT_UNAUTHORIZED` found:
  - **Kubernetes connector:** it refuses a kubeconfig with `insecure-skip-tls-verify`.
  - **Git:** it is never handed `GIT_SSL_NO_VERIFY`, and it refuses repository config
    that changes `http.sslVerify`.
  - **SMTP outputs:** they offer `security: none`, a plain connection chosen per
    output. It is not a way to accept an untrusted certificate.

  Nothing else matched.
- **Rotation needs a restart:**
  - The bundle is mounted with `subPath`, so a changed Secret reaches a pod only when it
    starts, and a client keeps the certificates it read when it was built.
  - To rotate, put both CAs in the Secret, restart the Deployments (`kubectl rollout
    restart`), move the servers to the new certificates, then remove the old CA and
    restart again.
  - Launched Jobs read the Secret when their pod starts.

| Shown | Not shown |
|---|---|
| Unit tests of allowlist mode in `orbit-security`: refusals, listed names and ranges, subpath base URLs, a refused redirect to another host, a followed redirect on the same host, a mode typo failing closed | An enforcing CNI, and DNS and connection logs kept outside ORBIT (T5) |
| API tests: save-time refusals for GitLab, GitHub, Kubernetes, OpenAI-compatible and Anthropic, the same documents saved in open mode, and a provider stored before the switch refused before its run | Public egress cut off on a real cluster |
| Worker test: the repository URL is checked and git follows no redirect | GitLab and inference reached on a real internal network |
| Launcher test: the policy reaches Jobs and Docker containers, and a profile cannot override it | Rotation on running pods. Registry pulls with a private CA, which the node runtime does, not ORBIT |
| Real TLS on loopback with `openssl`-made CAs: the bundle is trusted, an unknown CA is refused with no fallback, and both CAs in one bundle let clients work through a rotation | The web app's and the harnesses' trust, which belong to Node and the harness |
| `offline-bom.mjs render`: the profile carries the mode and the DNS limit, and the chart refuses the four unsafe allowlist settings | A connected GitHub run in allowlist mode. Open mode is unchanged, and the connected renders are line for line the same |

## Harness and inference

**What ORBIT gives Pi** for a platform provider:
- **Switches:** `PI_OFFLINE=1`, `PI_SKIP_VERSION_CHECK=1` and `PI_TELEMETRY=0`
  (`PI_OFFLINE_ENV` in `crates/orbit-harness/src/pi.rs`). In Pi 1.5.2 these gate the
  version check, install telemetry, model-catalog refresh and the download of Pi's `fd`
  and `rg` helpers. They are set after the operator's environment, so a profile or agent
  cannot turn them off.
- **The model:** `--provider orbit-platform --model <id>`, with a `models.json` holding
  that one provider and one model. Pi calls the `baseUrl` in this file. The provider's model
  wins over a model named in the agent's Pi settings; before #708 that setting replaced the
  model id sent to the endpoint. The file
  carries the provider's `contextWindow` and `maxTokens` when the provider sets them, so
  Pi needs no catalog.
- **Endpoint and credential:** `OPENAI_BASE_URL` and `OPENAI_API_KEY`, also set after the
  operator's environment. A key the operator's environment sets is removed when the
  provider has none. The credential is never written to disk. Pi refuses to run
  without a key, so a provider for an endpoint that checks none still needs one; any value
  works.
- **Helpers:** the Pi Dockerfile installs `ripgrep` and `fd-find`, which Pi's `grep` and
  `find` tools need. The image with `fd-find` has not been built yet.

`crates/orbit-harness/tests/process_supervision.rs` checks the switches, the model file,
the model and the endpoint variables with a stub Pi.
It also replays Pi 1.5.2's recorded output for the failure cases below through the
adapter.

**Local run.** `scripts/review/offline-pi/run.sh` runs the real Pi from a worker image on
a Docker network with no route out:
- **The recorder** is the only other host on the network. It logs every DNS question and
  every connection on TCP 80, 443 and 8080, and serves a scripted OpenAI-compatible model
  and a tool broker. It does not see other ports, or connections to a literal address.
- **The worker container** runs as the image's non-root user with a read-only root and
  empty caches.

`scripts/review/offline-pi/record-local.jsonl` is the redacted record for Pi 1.5.2 on
arm64. The image was built locally; its source commit is not recorded.

| Case | What the record shows |
|---|---|
| Control | A lookup of a reserved name and a connection to a public name both appear, and both fail for the process. The record would show them. |
| Tool use, streamed | One lookup of the endpoint's name and two streamed requests to it, one before the `ls` tool runs and one after. Nothing else. |
| Second cold start | The same, in a new container with empty caches. Resuming a session after a restart was not run. |
| `find` with the switches | No request of Pi's own. The tool failed because the image had no `fd`; the image now installs `fd-find`, but that build was not run. |
| `find` without the switches | Three lookups of `github.com` and three connections to it: Pi tried to download `fd`. |
| ORBIT's policy extension | Before the tool ran, the extension looked up the broker's name and posted the call to `/policy`. Nothing else. |
| Endpoint answering 503 | Four requests to the same host and model, then `stopReason: error`. The adapter fails the run with the 503. |
| Endpoint refusing connections | Four lookups of the same name, then `ECONNREFUSED`. The adapter fails the run with it. |
| No credential | Pi exits 1 with `No API key found` before any request. The adapter says to set the provider's API key. |
| `OPENAI_BASE_URL` naming another host | Pi called the `baseUrl` from `models.json` only. |
| A Pi settings model, as before #708 | Pi warned that the model was not defined, then sent that model id to the same endpoint. No other host. |
| `ls` without the switches | The same requests as with them. In a short `--print` run, Pi 1.5.2 makes no other request at startup. |

**Not shown:**
- **Model:** a real model on internal inference. The run used a scripted endpoint.
- **Environment:**
  - a site, an enforcing CNI or T5's records;
  - amd64;
  - the Pi image with `fd-find`. Building it needs package downloads that were not run
    here.
- **Run paths:**
  - The run did not go through ORBIT's API, worker and launcher, so approval, pause and
    resume, cancellation and timeout were not shown with the real Pi.
  - `process_supervision.rs` covers cancellation and timeout with a stub.
  - Pi's MCP bridge (`.pi/mcp.json`) was not loaded.
- **Pi features not run:** the share command and `pi install`.

## Checks and dependency inputs

A fixed check runs its command on an export of the committed tree, never on the
workspace. **A check never fetches.** Its inputs are the committed tree and the
toolchain in the worker image.

**Environment.** Each check process gets only:
- the worker's `PATH`;
- an empty `HOME` of its own;
- where the worker keeps its Rust toolchains: `RUSTUP_HOME`, or the worker's own
  `~/.rustup`;
- the offline settings in `CHECK_OFFLINE_ENV` (`crates/orbit-contracts/src/checks.rs`):
  `CARGO_NET_OFFLINE`, `RUSTUP_AUTO_INSTALL=0`, `npm_config_offline`,
  `YARN_ENABLE_NETWORK=0`, `PIP_NO_INDEX` and `UV_OFFLINE`.

The offline settings are a second line for tools a test starts, not a guarantee: with
`npm_config_offline=true`, npm 11.21.3 in the Pi image failed `npm ci` at once with
`ENOTCACHED`, but still made one lookup and one connection to `registry.npmjs.org`
first (below). What keeps a check off the network is
that its fixed command installs nothing, and NetworkPolicy. `RUSTUP_AUTO_INSTALL=0` does
stop rustup from installing a toolchain.

No credential, proxy, registry, cargo home or package cache of the worker reaches a
check. The export, the check's `HOME` and what it builds there are removed when the check
ends. `PATH` and the toolchain store are the image's, shared by every run in the pod;
checks do not write to them, but an agent's task running under the same user could.

**Toolchain probe.** Before the command runs, the worker runs the check's toolchain probe
(`node --version`, `cargo --version` or `python3 -I --version`) in the exported tree.
If the probe cannot start or fails, the check reports `Missing`. That covers a toolchain
that is absent, and one that `rustup` would have to install for the tree's
`rust-toolchain.toml`. `Missing` never proves anything; only `Passed` on the final commit
and tree does.

| Check | Toolchain | What the committed tree must hold | In the profile's Pi image |
|---|---|---|---|
| `node-test-v1` (`node --test`) | Node.js in the image | Every module the tests import, including `node_modules`. The command installs nothing and does not compare `package-lock.json` with `node_modules`. | Runs |
| `cargo-test-v1` (`cargo test --locked --offline`) | `cargo` in the image; under rustup, the pinned toolchain in `RUSTUP_HOME` | Vendored crates (`cargo vendor`) with the source replacement in `.cargo/config.toml`, and a `Cargo.lock` that matches them | `Missing`: no Rust toolchain |
| `python-unittest-v1` (`python3 -I -m unittest discover`) | `python3` in the image | Every module the tests import, inside the tree. `-I` ignores `PYTHONPATH` and user site packages. | `Missing`: no `python3` |

**Not supported:**
- installing dependencies during a check;
- a registry mirror or shared cache used by a check;
- `cargo-test-v1` and `python-unittest-v1` in the Pi image;
- checking a Node lockfile against `node_modules`.

**Preparing inputs outside the boundary:**
- **Rust:** run `cargo vendor` on a connected machine. Commit `vendor/`, the
  `[source.crates-io] replace-with` setting it prints (in `.cargo/config.toml`) and
  `Cargo.lock`.
- **Node:** install with `npm ci` on a connected machine and commit `node_modules`. The
  alternative is tests that import nothing outside the tree.
- **Python:** commit the packages the tests import inside the tree, or test only with
  the standard library.
- **Image toolchains:** a site that needs Rust or Python checks adds those toolchains
  when the image is built outside the boundary (#706).

**Shown.** `dependencies_come_from_the_committed_tree` in `services/worker/src/checks.rs`
runs each check through the worker's own code on macOS:

| Check | Inputs in the tree | Result |
|---|---|---|
| `python-unittest-v1` | a vendored package | `Passed` |
| `python-unittest-v1` | none | `Failed` |
| `node-test-v1` | `node_modules` committed | `Passed` |
| `node-test-v1` | none | `Failed` |
| `cargo-test-v1` | a vendored crate | `Passed` |
| `cargo-test-v1` | the same `Cargo.lock` without `vendor/` | `Failed` |
| `cargo-test-v1` | a mismatched `Cargo.lock` checksum | `Failed` |
| `cargo-test-v1` | an empty toolchain store, so rustup would have to install | `Missing`, and the store stays empty |

Other tests in the same file cover:
- what reaches a check: a token, proxy, `CARGO_HOME` and registry setting do not;
- the export and `HOME` being gone after a check;
- a failing baseline, a committed pass and a dirty tree (`Stale`);
- a check the broker does not allow (`Skipped`);
- timeout and cancellation;
- the process group being killed.

**In the Pi image, on a network with no route out.** The commands ran directly in
`orbit-worker-pi` (arm64, built locally), with the offline settings, on the recorder
network from #708. They did not run through the worker binary. The redacted record is
`scripts/review/offline-checks/record-local.jsonl`.

| Command | Result | Lookups and connections |
|---|---|---|
| `node --test`, `node_modules` in the tree | exit 0 | none |
| `node --test`, no `node_modules` | exit 1 | none |
| `python3 -I --version`, `cargo --version` | not found | none |
| `npm ci` with the offline settings | `ENOTCACHED` at once | 1 lookup and 1 connection, to `registry.npmjs.org` |
| `npm ci` without them | network error after retries | 8, all to `registry.npmjs.org` |

**Not shown:**
- a worker Job on a cluster, or T5's records;
- the checks through the worker binary on Linux;
- a fixture on an internal GitLab.

**Packages an agent installs during a task (N10).** These are not checks. They run in
the harness's environment, and nothing in the profile names an internal package source
yet. As the `npm ci` rows show, a task that runs a package manager tries the public
registry: the offline settings make it fail sooner, but do not stop every attempt. Until an internal source is set
through a worker profile environment mapping, such a task fails, and NetworkPolicy is
what refuses the attempt.

## Reading the tables

Each dependency has one class:

| Class | Meaning |
|---|---|
| bundled | Inside the imported images or chart. Nothing is reached. |
| internal | Reaches a service the site provides, through the setting named in the row. |
| disabled | Would reach outside by default or when configured; the profile turns it off. |
| blocking | Not solved or not known. The profile cannot be claimed until the owner closes it. |

Evidence says how the row is known today:

| Evidence | Meaning |
|---|---|
| code | Read in this repository. |
| rendered | Shown by the render check in CI. |
| unverified | Depends on other software or on a live cluster, and has not been established. |
| observed | Seen on a disconnected cluster, with a record kept at the site. No row has this yet. |

The owner is the issue that closes the row or runs its test. A test listed against a row
is defined on this page; none has been run.

## Findings

Blocking rows, by owner:

- **#706 (distribution).** No blocking row is left:
  - Images can be pinned by digest, and `images.requireDigest` requires it (I5).
  - The NATS pod takes the pull secret (I3).
  - Every bundled image is pinned by the digest it was exported with (U3). The bundle
    also refuses the tags `latest`, `dev`, `edge` and `main` by name. Any other tag
    (`17-alpine`, say) may still move upstream; the digest is what holds.

  What has not been observed is listed in [The bundle](#the-bundle).
- **#707 (network and trust).** No blocking row is left:
  - `outbound.mode: allowlist` refuses unlisted hosts in the API and every worker (N11).
  - DNS goes only to the cluster resolver (N13).
  - The launcher and the web app have egress policies (N14).

  What rests on NetworkPolicy alone, and what has not been observed, is in
  [Network and trust](#network-and-trust).
- **#708 (harness and inference).** No blocking row is left. Pi 1.5.2 is pinned, its
  startup network operations and helper downloads are switched off, and the Pi Dockerfile
  now installs the `fd` helper it lacked (N5). What was run, and what was not, is in
  [Harness and inference](#harness-and-inference).
- **#709 (checks).** Checks run offline from the committed tree, and a missing toolchain
  is reported as `Missing`. In the Pi image only `node-test-v1` can run (N9). No internal
  package source is defined for what an agent installs during a task (N10). See
  [Checks and dependency inputs](#checks-and-dependency-inputs).
- **#710 (Jobs).** Behaviour with the registry down has not been observed (X3).
- **#711 (lifecycle).** The licence is mounted with `subPath`, so a renewed Secret
  needs a restart of the API (R1). Master key rotation does not exist (R4). No backup
  tooling ships (X5).

Other things found while reading:

- Two build inputs are not repeatable: operating system packages are upgraded to whatever
  the mirror serves, and the global npm installs of pnpm, Pi and Claude Code pin only the
  top-level version (P4, P5).
- Only one pull secret, the CA Secret, the image prefix and tag and the tools image reach
  launched Jobs. `extraEnv`, `nodeSelector`, `tolerations` and `affinity` do not, and
  the launcher has no proxy handling.
- Harness processes start with a cleared environment. Proxy variables and vendor switches
  reach them only through worker profile environment mappings (N6).
- The bundled PostgreSQL takes its password as a plain chart value (I8).

## Decisions still open

- **Harness.** Pi 1.5.2 is the one harness of the profile. OpenCode and Claude Code are outside it for the reasons in the harness
  table. The choice still has to hold in T6 on a site.

## What may leave a site

The maintainer adopted the export boundary at the end of this page on 13 December 2026
(#705). That decision fixes what ORBIT's own tooling and tests assume. It approves no
export: the owner of the site approves each one.

- **Stays inside:** raw logs, prompts and model output, source code and diffs,
  credentials and licence contents, the site's layout (names, addresses, ranges) and
  incident records.
- **May leave:** one summary per test, in the format of
  `deploy/offline/evidence-summary.example.json`: the test, the day, the result,
  versions and digests from the inventory, the platform's products and versions, counts
  of DNS questions and outbound attempts, the public names something tried to reach,
  and one line about the failing step.

Before a summary leaves:

1. Write it inside the site. Replace site values with the placeholders of the inventory
   (`site.example`, `192.0.2.0/24`).
2. Put the site's own names and addresses in a file, one per line, and run the check
   inside the site. The file stays there.

   ```bash
   node scripts/offline-bom.mjs summary summary.json --site-values site-values.txt
   ```

3. The owner of the site reads the summary and records the approval in it as
   `"review": { "approved": true, "by": "site owner", "date": "…" }`. The role is
   recorded, not the person's name.

The check refuses a field outside the format, a destination that is not public, a
failure line with an address outside the placeholder range or a name outside the
placeholder domain, an e-mail address, anything shaped like a key, token or
certificate, any of the site values given, and a summary without the approval. A
refusal names the field and the kind of value, never the value. It errs towards
refusing: a file name such as `values.yaml` in the failure line reads as a host name.

Passing the check is necessary, not sufficient. It cannot know a customer's name that
is not in the list of site values, and it does not replace the reading in step 3.
No summary has left a site: nothing has been observed on one yet.

## Inventory

<!-- offline-bom:start (generated by scripts/offline-bom.mjs write; do not edit) -->

### Topology

| Part | Supplied by | Note |
|---|---|---|
| Kubernetes cluster | the site | One cluster, linux/amd64 nodes, no route to the internet from nodes or pods. |
| Container registry | the site | Holds every image in this file. Reached by the nodes, not by pods. |
| DNS | the site | Cluster DNS plus a site resolver that answers only internal names. |
| Certificate authority | the site | Signs the ingress, registry, GitLab, inference and identity provider certificates. Its bundle is a Secret. |
| Time source | the site | Licence expiry, token validity and TLS all depend on the node clock. |
| Identity provider (OIDC) | the site | The chart refuses development sign-in in production. |
| GitLab | the site | Self-managed. Work source, repository access and change requests. |
| Inference endpoint | the site | OpenAI-compatible API on an internal address. |
| ORBIT API, web app and launcher | the bundle | Three Deployments from the chart. |
| PostgreSQL | the bundle | Bundled single instance with one volume, to keep the topology minimal. The deployment guide calls it not production-grade; an external database is the alternative, and is then part of the site's own inventory. |
| Event bus (NATS) | the bundle | Always on: the chart sets the event driver to NATS, bundled or external, and the API refuses the in-memory driver in production. |
| Worker Jobs | the bundle | One Job per team step when the team has automatic launch and a worker profile; created by the launcher from the profile's image, with the tools image as an init container. |

### Platform assumptions

| Item | Assumption | Evidence | Note |
|---|---|---|---|
| Kubernetes version | 1.30 or newer for this profile, because the launcher admission policies are on. | rendered | CI validates the manifests against the 1.30.0 schemas, and against 1.27.0 with the admission policies off. The chart sets no kubeVersion. No version has been run disconnected. |
| Architecture | linux/amd64 only. | code | CI builds amd64. Dockerfiles that download binaries carry arm64 checksums; no arm64 image is published or tested in CI. |
| CNI | Enforces NetworkPolicy egress rules with ipBlock. | unverified | No CNI has been tested. A CNI that does not enforce policy accepts the objects and ignores them, so enforcement must be observed (T5). |
| Ingress | ingress-nginx with IngressClass nginx and a TLS Secret signed by the site CA. | rendered | The chart sets ingress-nginx annotations: 600 second timeouts and buffering off for event streams. Other controllers are untested. |
| Storage | A default StorageClass with ReadWriteOnce volumes: 5Gi for PostgreSQL and 2Gi for NATS. | rendered | Worker workspaces and the tools directory are emptyDir volumes on node ephemeral storage, sized by the worker profile (tools: 1Gi). |
| Resources | Chart defaults per component; worker Jobs take theirs from the worker profile. | rendered | See the resources keys in values.yaml. Each Job adds a tools init container limited to 500m CPU and 128Mi. |
| Node image cache | Empty at the start of every cold-cache test. | unverified | Every pull uses IfNotPresent, so a warm cache hides a missing image. |

### Secrets created on site before the install

| Secret | Keys | Used by |
|---|---|---|
| `orbit-registry` | a registry credential (kubernetes.io/dockerconfigjson) | ORBIT pods and launched Jobs |
| `orbit-ca` | ca-bundle.crt | API, web app and launched Jobs |
| `orbit-tls` | tls.crt, tls.key | ingress |
| `orbit-license` | license.jwt | API |
| `orbit-secrets` | master-key, database-url, oidc-client-secret, launcher-token | API; the launcher reads launcher-token too, and neither starts without it. database-url names the bundled PostgreSQL service and carries the same password as the postgresql.password value given at install. |

### Harness

The profile runs one harness: **Pi** (pinned at 1.5.2). Pi takes a platform provider, so the internal endpoint, model, limits and credential come from ORBIT. The adapter sets PI_OFFLINE=1, PI_SKIP_VERSION_CHECK=1 and PI_TELEMETRY=0 on every run and defines one provider with one model. A local run of the Pi 1.5.2 image on a network with no route out reached only the endpoint and, with ORBIT's extension, the broker (scripts/review/offline-pi/record-local.jsonl). It has not run on a site.

| Outside the profile | Why |
|---|---|
| OpenCode | The one-shot path sets none of OpenCode's disable switches, and the generated configuration names provider packages that the image does not pre-install. |
| Claude Code | Does not take platform providers. It needs its own credential and endpoint through a worker profile environment mapping, and only its updater is switched off. |
| Mock | Runs no model. Useful for checking the pipeline, not as evidence for the profile. |

### Images

| Image | In the profile | Pulled by | Version from | Note |
|---|---|---|---|---|
| `orbit-api` | Chart | API Deployment | `appVersion` in `deploy/helm/orbit/Chart.yaml` |  |
| `orbit-web` | Chart | web Deployment | `appVersion` in `deploy/helm/orbit/Chart.yaml` |  |
| `orbit-launcher` | Chart | launcher Deployment | `appVersion` in `deploy/helm/orbit/Chart.yaml` |  |
| `postgres` | Chart | PostgreSQL Deployment | `postgresql.image` in `deploy/helm/orbit/values.yaml` | Floating tag upstream. Mirror it and pin the digest on site. |
| `nats` | Chart | NATS Deployment | `nats.image` in `deploy/helm/orbit/values.yaml` | Floating tag upstream. Mirror it and pin the digest on site. |
| `orbit-worker` | Build only | base of the harness images | `appVersion` in `deploy/helm/orbit/Chart.yaml` | Not run in the profile, but the Pi image is built on it. |
| `orbit-worker-pi` | Launcher, at run time | worker Job, through the launcher | `appVersion` in `deploy/helm/orbit/Chart.yaml` |  |
| `orbit-worker-tools` | Launcher, at run time | init container of every worker Job | `appVersion` in `deploy/helm/orbit/Chart.yaml` |  |
| `orbit-worker-opencode` | Outside the profile | not in the profile | `appVersion` in `deploy/helm/orbit/Chart.yaml` |  |
| `orbit-worker-claude` | Outside the profile | not in the profile | `appVersion` in `deploy/helm/orbit/Chart.yaml` |  |

### Pinned components

| Component | Inside | Version from |
|---|---|---|
| Rust toolchain | build | `rust` in `versions.json` |
| Node.js | orbit-web, orbit-worker-pi, orbit-worker-claude | `node` in `versions.json` |
| pnpm | build | `packageManager` in `package.json` |
| Pi | orbit-worker-pi | `pi` in `versions.json` |
| OpenCode | orbit-worker-opencode | `opencode.version` in `versions.json` |
| Claude Code | orbit-worker-claude | `claudeCode` in `versions.json` |
| gh | orbit-worker-pi, orbit-worker-opencode | `gh.version` in `versions.json` |
| glab | orbit-worker-pi, orbit-worker-opencode | `glab.version` in `versions.json` |
| yq | orbit-worker-tools | `workerTools.yq.version` in `versions.json` |
| kubectl (worker tool) | orbit-worker-tools | `workerTools.kubectl.version` in `versions.json` |
| helm (worker tool) | orbit-worker-tools | `workerTools.helm.version` in `versions.json` |
| tofu | orbit-worker-tools | `workerTools.tofu.version` in `versions.json` |
| kubectl (launcher) | orbit-launcher | `ARG KUBECTL_VERSION` in `deploy/docker/launcher.Dockerfile` |
| docker CLI (launcher) | orbit-launcher | `ARG DOCKER_VERSION` in `deploy/docker/launcher.Dockerfile` |

### Connected preparation

| ID | Input | Hosts | Pin | Repeatable | Note |
|---|---|---|---|---|---|
| P1 | Base images | docker.io | tag and digest | yes | Every FROM line names a digest. |
| P2 | Rust crates | crates.io | Cargo.lock, --locked | yes | cargo fetch and cargo build run with --locked. |
| P3 | Web dependencies | registry.npmjs.org | pnpm-lock.yaml, --frozen-lockfile | yes | Fonts come from the same lockfile and are served by the web app. |
| P4 | Global npm installs | registry.npmjs.org | top-level version only | no | No lockfile or integrity check covers the packages these installs pull in, so two builds can differ. |
| P5 | Operating system packages | deb.debian.org, dl-cdn.alpinelinux.org | none | no | apt-get upgrade and apk upgrade take whatever the mirror serves on the build day. |
| P6 | Release binaries | github.com, gitlab.com, dl.k8s.io, get.helm.sh, download.docker.com | version and SHA-256 | yes | gh, glab, OpenCode, yq, kubectl, helm, tofu and the docker CLI. Each download is checked against a pinned checksum. |
| P7 | PostgreSQL and NATS images | docker.io | floating tag | no | The chart names tags, not digests. The bundle must record the digest it mirrored. |
| P8 | Published ORBIT images and chart | ghcr.io, github.com | release tag | no | The alternative to building. Pin the images with <component>.digest (I5); the scripts also push a latest tag. |
| P9 | Licence token | none | signed token | yes | Issued by the vendor outside the site and carried in as a file. |

### Dependencies inside the boundary

#### Install

| ID | Dependency | Class | How | Owner | Test | Evidence |
|---|---|---|---|---|---|---|
| I1 | ORBIT images for the API, web app and launcher | internal | imageRegistry and imagePullSecrets | #706 | T1 | rendered |
| I2 | PostgreSQL image | internal | postgresql.image set to the full mirror reference; the key ignores imageRegistry | #706 | T1 | rendered |
| I3 | NATS image | internal | nats.image set to the full mirror reference with its digest. The NATS pod takes imagePullSecrets like every other pod (#706). | #706 | T1 | rendered |
| I4 | Helm chart | bundled | No subcharts, no hooks and no install Jobs. Installed from the chart archive in the bundle (scripts/offline-bundle.mjs). | #706 | T1 | rendered |
| I5 | Image identity | internal | Each ORBIT component takes a digest (<component>.digest), and PostgreSQL and NATS a full reference ending in @sha256. images.requireDigest refuses to render an image without one. scripts/offline-bundle.mjs import writes these values from what the site registry stored. | #706 | T1 | rendered |
| I6 | Names for the ingress, registry, GitLab, inference and identity provider | internal | Site DNS | #707 | T1, T5 | unverified |
| I7 | Certificates and CA bundle | internal | caCertificates and the ingress TLS Secret. ORBIT's own HTTPS clients trust the bundle, refuse a certificate it does not vouch for, and read it when built (a rotated bundle reaches clients built afterwards); shown on loopback TLS, not on a cluster. | #707 | T2 | code |
| I8 | Secrets: master key, database password, registry credential, OIDC client secret | internal | Five Secrets created on site before the install (see the table). The bundled PostgreSQL also takes its password as a plain chart value. | #707 | T1 | rendered |

#### First start

| ID | Dependency | Class | How | Owner | Test | Evidence |
|---|---|---|---|---|---|---|
| F1 | Database migrations | bundled | Embedded in the API and run at start-up (api.autoMigrate) | #706 | T1 | code |
| F2 | Licence check | bundled | Signature verified against keys built into the API. No network call. | #711 | T2, T7 | code |
| F3 | Sign-in | internal | OIDC discovery, token exchange and keys from the site identity provider, trusted through the CA bundle | #707 | T2 | code |
| F4 | Demo data and seeded worker profile | disabled | platform.seedDemo and platform.seedWorkerProfile set to false; the worker profile is created on site with the mirrored image | #706 | T2 | rendered |
| F5 | Fonts, scripts and styles in the browser | bundled | Served by the web app. The content security policy allows the ORBIT origin only. | #707 | T4 | code |
| F6 | Next.js telemetry | disabled | NEXT_TELEMETRY_DISABLED=1 in the image and in the chart | #707 | T5 | rendered |
| F7 | Worker and tools images for the first Job | internal | ORBIT_IMAGE_PREFIX, ORBIT_IMAGE_TAG and ORBIT_LAUNCHER_TOOLS_IMAGE follow imageRegistry; one pull secret from launcher.imagePullSecret. images.allowedPrefixes and images.requireDigest make the launcher admission policy refuse worker pods with an image from elsewhere or without a digest; a profile created on site sets its tag to <version>@sha256:... | #706 | T2, T3 | rendered |

#### Normal operation

| ID | Dependency | Class | How | Owner | Test | Evidence |
|---|---|---|---|---|---|---|
| N1 | GitLab API: polling, labels, comments, change requests | internal | Connection baseUrl. With outbound.mode=allowlist, a connection left on the public default or naming a host off the list is refused when saved, and the guard refuses the default again at use. | #707 | T2, T5 | code |
| N2 | Git clone and push from the worker | internal | Connection cloneBaseUrl, with the CA bundle passed to git. With outbound.mode=allowlist, the repository URL is checked against the list before git runs, and git follows no redirect. | #707 | T2, T5 | code |
| N3 | Model requests | internal | An openai_compatible provider with the internal baseUrl. Pi gets one provider with one model and the provider's context and output limits, and is started with --provider and --model. With the endpoint down, Pi retried the same host and model three times and the run failed; it tried no other provider or host. | #708 | T2, T6 | code |
| N4 | Model discovery | internal | Only when someone tests a provider: one request for the model list at the provider's own baseUrl. compat.modelsEndpoint=false skips it. No catalog is fetched from anywhere else. | #708 | T6 | code |
| N5 | What the harness sends on its own: update checks, telemetry, model catalogs, plugins | disabled | The Pi adapter sets PI_OFFLINE=1, PI_SKIP_VERSION_CHECK=1 and PI_TELEMETRY=0. In Pi 1.5.2 these gate the version check, install telemetry, catalog refresh and the download of its fd and rg helpers. In a local run with DNS and connections recorded, Pi asked for the endpoint's name only, and the broker's with ORBIT's extension. The model file the adapter writes for Pi names a schema address at pi.dev; that run made no request for it, and nothing else is known about when Pi would read it. Without the switches, its find tool tried to download fd from github.com, so the Pi Dockerfile now installs fd-find; that image has not been built. The share command and pi install were not run. Not yet observed on a site. | #708 | T6 | unverified |
| N6 | Harness settings from the operator | internal | Harness processes start with a cleared environment and inherit a fixed list (paths and CA variables). Proxy variables and vendor switches reach them only through worker profile environment mappings. | #708 | T6 | code |
| N7 | Worker tools (yq, kubectl, helm, tofu) | bundled | Copied from the tools image by an init container. Nothing is installed at run time. | #706 | T3 | code |
| N8 | gh and glab | bundled | Inside the Pi worker image | #706 | T3 | code |
| N9 | Repository checks | bundled | A check runs on an export of the committed tree with an empty HOME, the worker PATH and RUSTUP_HOME, and offline settings for cargo, rustup, npm, yarn, pip and uv; it installs nothing. Dependencies must be in the tree (vendored crates, node_modules, Python packages). A toolchain that is absent or would have to be installed reports Missing. The Pi image runs node-test-v1 only; cargo-test-v1 and python-unittest-v1 report Missing there. | #709 | T8 | code |
| N10 | Packages an agent installs during a task | blocking | No internal package source is defined yet. A task that runs a package manager fails or tries a public registry. | #709 | T8 | unverified |
| N11 | Refusing public hosts in the application | internal | outbound.mode=allowlist: only outbound.allowedHosts pass, in the API and in every worker; the launcher hands the policy on and a profile cannot replace it. Model calls, tools and git in a worker pod are outside this check and rest on NetworkPolicy. | #707 | T5 | code |
| N12 | Worker egress | internal | networkPolicy.worker.egressCidrs emptied; GitLab and inference added in extraEgress. Launched Jobs carry the labels the policy selects. | #707 | T5 | rendered |
| N13 | DNS from workers | internal | networkPolicy.dns.to limits port 53 to the named resolvers in every chart policy; the profile names the cluster DNS. The chart default still allows any address. | #707 | T5 | rendered |
| N14 | Egress of the API, launcher and web app | internal | The API rule lists GitLab, inference and the identity provider (networkPolicy.api.extraEgress). networkPolicy.launcher and networkPolicy.web restrict the launcher to DNS and the Kubernetes API server, and the web app to DNS, orbit-api and the identity provider. | #707 | T5 | rendered |
| N15 | Launcher to the Kubernetes API | bundled | kubectl inside the launcher image with the pod's service account. The launcher makes no other outbound call, so it needs no site CA bundle. | #710 | T3 | code |
| N16 | ORBIT telemetry and update checks | bundled | None exist. Metrics are pulled from /metrics by a site monitoring system. | #707 | T5 | code |
| N17 | Public services ORBIT can talk to: GitHub, Telegram, X, S3, webhooks, mail, hosted model providers | disabled | Not configured in the profile. Nothing calls them until a connection, output or provider is created. Public GitHub is a separate connected configuration. | #707 | T5 | code |
| N18 | Browser | internal | Needs the ORBIT ingress and, for sign-in, the site identity provider. Everything else is served by the web app. The pages link to issue pages on the configured code host. | #707 | T4 | code |
| N20 | One Job per run | internal | A team setting, not a chart value: with automatic launch and a worker profile, each step gets its own Job. A profile launched by hand runs as a long-lived Deployment instead, which this profile does not cover. | #710 | T3, T10 | code |
| N19 | Clock | internal | Site time source on every node | #711 | T7 | unverified |

#### Renewal

| ID | Dependency | Class | How | Owner | Test | Evidence |
|---|---|---|---|---|---|---|
| R1 | Licence renewal | blocking | A new token in the Secret, then a restart of the API: the chart mounts the file with subPath, which Kubernetes does not refresh in a running pod. No network call. | #711 | T7 | code |
| R2 | Certificate and CA rotation | internal | New Secret content. The CA variables are read when a process starts. | #711 | T7 | unverified |
| R3 | Registry, GitLab and inference credentials | internal | Pull secret replaced in the namespace; connection and provider credentials replaced in ORBIT, stored encrypted | #711 | T7 | unverified |
| R4 | Master key rotation | blocking | Not implemented: ADR 0004 records that key rotation does not exist yet. | #711 | T7 | unverified |

#### Upgrade

| ID | Dependency | Class | How | Owner | Test | Evidence |
|---|---|---|---|---|---|---|
| U1 | New images and chart | internal | Imported from a new bundle into the site registry. Migrations are embedded and append-only. | #711 | T9 | code |
| U2 | Harness and tool versions | bundled | Pinned inside the worker and tools images. An upgrade is a new image, never a download on the cluster. | #706 | T9 | code |
| U3 | Mutable tags | internal | When ORBIT_IMAGE_TAG is unset, the API falls back to its own release version, not latest (#706). The build and push scripts still publish a latest tag. The bundle pins every image by the digest it was exported with and also refuses the latest, dev, edge and main tags by name; other tags may still move upstream. | #706 | T9 | code |

#### Recovery

| ID | Dependency | Class | How | Owner | Test | Evidence |
|---|---|---|---|---|---|---|
| X1 | Pods rescheduled to a node with an empty image cache | internal | Every image, including the tools image, PostgreSQL and NATS, is pulled again from the site registry | #710 | T3 | unverified |
| X2 | Event bus loss | bundled | By design PostgreSQL holds the durable state, workers poll the API, and readiness ignores a NATS outage. What a run does during an outage has not been observed. | #710 | T10 | unverified |
| X3 | Registry unavailable | blocking | Running pods continue; a Job on a node without the image cannot start. How ORBIT reports and recovers this has not been observed. | #710 | T10 | unverified |
| X4 | Job cleanup | bundled | Finished Jobs are removed after 300 seconds and stopped at the deadline (7200 seconds unless set) | #710 | T10 | code |
| X5 | Database backup and restore | blocking | No backup tooling is in the bundle. The procedure and its tools must come with it. | #711 | T11 | unverified |

### Tests

| ID | Test | Owner | Starting state | Steps | Passes when | Negative case |
|---|---|---|---|---|---|---|
| T1 | Cold-cache install | #706 | New cluster or wiped nodes: the image list on every node is recorded and holds no ORBIT, PostgreSQL or NATS image. The site registry holds only what the bundle imported. | Verify the bundle, import it, install the chart from the local archive with the profile values. | Every pod is ready. The images pulled, by digest, equal the bundle's list. No denied or public destination appears in T5's records. | Remove one image from the registry: the install must fail on that image and name it. |
| T2 | First use | #707 | T1 passed. A browser with a new profile on a machine inside the boundary. | Sign in through the site identity provider, check the licence state, add the GitLab connection and the internal provider, test the provider, run one work item to its change request. | Each step succeeds over certificates signed by the site CA. | Remove the CA bundle: sign-in, the provider test and the clone must each fail with a certificate error, not hang or fall back. |
| T3 | Cold node | #710 | A node that has never run an ORBIT pod, with its image list recorded. | Force the next Job, and then each Deployment, onto that node. | The worker and tools images are pulled from the site registry with the launcher's pull secret, and the run completes. | Withdraw the pull secret: the Job must fail visibly in ORBIT, and no other secret may be used. |
| T4 | Browser | #707 | New browser profile, cache empty, on a machine whose only routes are to the ORBIT ingress and the site identity provider. | Sign in, then open every main page and a run's live view while recording the network log and the security policy reports. | Every request goes to the ORBIT origin, apart from the sign-in redirects to the identity provider. Fonts and icons render. | The recording must show a deliberate request to a reserved name such as blocked.invalid as failed, to prove it sees failures. |
| T5 | Independent observation of DNS and outbound attempts | #707 | Query logging on the cluster DNS and the site resolver. Logging of allowed and refused connections at the boundary for the node and pod address ranges. Flow logs from the CNI where it has them. | Keep the three records running through T1 to T11. Compare them with ORBIT's own logs afterwards, never instead. | Every name asked and every destination tried is on the internal list. An attempt counts even when it was refused. | Before each run, from a node, a worker pod and the API pod, look up and connect to a reserved name. All three records must show the attempt and the refusal; if one does not, that record proves nothing. |
| T6 | Harness and inference | #708 | T1 passed. The inference endpoint logs requests. | Run a task with the Pi worker image against the internal provider, with T5 recording. Repeat with the endpoint stopped. | Model requests reach the internal endpoint only. No update check, telemetry, catalog or plugin request appears in T5's records. | With the endpoint stopped the run must fail and say so; it must not try another provider or host. |
| T7 | Renewal | #711 | A running install with a licence close to expiry and certificates close to rotation. | Replace the licence Secret, the CA bundle, the ingress certificate and the pull secret, one at a time. | Each change takes effect by the documented step, and the step says whether a restart is needed. | An expired licence and a wrong clock must each produce the documented state, with no network attempt. |
| T8 | Checks and dependency inputs | #709 | A fixture repository on the internal GitLab for each fixed check command. | Run each check in a worker Job with T5 recording. | The check runs from inputs inside the boundary and reports a receipt. | A repository whose dependencies are missing must fail the check with that reason and make no outbound attempt that succeeds. |
| T9 | Upgrade | #711 | A running install of the previous version. The new version's images are on no node. | Import the new bundle, upgrade the chart, run one work item. | Migrations apply, work in progress is kept or reported, and only bundle images are pulled. | A bundle that fails verification must not be imported. |
| T10 | Interruption | #710 | Runs in progress. | Stop the event bus, the registry, a worker node and the API, one at a time. | Each run ends in a recorded state, finished Jobs are removed, and nothing is retried against a public host. | With the registry stopped, a Job on a cold node must fail with an image error that ORBIT shows. |
| T11 | Restore | #711 | A backup taken from a running install, and an empty namespace on a cluster with empty caches. | Install from the bundle and restore the backup. | Agents, connections and history are back, and secrets decrypt with the restored master key. | A restore with the wrong master key must fail clearly. |

### Evidence export boundary

May leave the site:

- Test identifier, date and result
- ORBIT version and the component versions and digests from this file
- Kubernetes minor version and the product names and versions of the CNI, ingress controller and storage driver
- Counts of DNS questions and outbound attempts, split into internal and other
- Public names or addresses that something tried to reach
- The failing step and an error message with site values replaced by the placeholders in this file

Stays inside:

- Host names, addresses, address ranges, cluster, node and namespace names, and anything else that describes how the site is laid out
- Names and e-mail addresses of people, repository and project names
- Source code and repository contents
- Issue text, prompts, model output, diffs and run transcripts
- Raw logs, packet captures and browser recordings
- Incident records, alerts and their timelines
- Certificates, tokens, keys and licence contents, including the customer name

Only a redacted summary leaves, in the format of deploy/offline/evidence-summary.example.json. The owner of the site reads each summary and approves it before it leaves. Anything not on the first list stays inside.

Adopted on 2026-12-13 by the maintainer. The decision adopts these lists for implementation and approves no export. The owner of the site approves each summary before it leaves.

<!-- offline-bom:end -->

## Limits

- The inventory covers what this repository builds and configures. What GitLab, the
  inference server, the registry, the identity provider and the cluster itself need is
  the site's own inventory.
- The Docker launch path and the Compose stack are not part of the profile.
- The Kubernetes, Exchange, X and Telegram connectors, S3 and mail outputs, Vault and the
  control-plane MCP server are outside the profile and were not traced further than
  "not called unless configured".
- A warm image cache, a browser with cached assets or a cluster with a default route
  each make a missing dependency invisible. A result without the starting state in the
  test table and the three records of T5 is not evidence.
