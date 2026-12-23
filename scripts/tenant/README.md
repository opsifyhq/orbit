# ORBIT as a hosted tenant

`orbit_tenant.py` builds one exact commit of ORBIT and runs it on a shared cluster where you
may install only one Deployment. It needs Python 3.11 or newer, Git, Docker with Buildx, and
`kubectl`.

Use it to try a commit on a cluster that hands out a `TenantContract` v2. For a normal
installation use the [Helm chart](../../docs/development/deployment.md). This path has not yet
run on a cluster; its tests are offline.

## What runs

One pod named `control` holds web (port 8080, forwards `/api/*`), API and launcher. API and
launcher listen on loopback only. The launcher starts long-running workers as Deployments in
the tenant's workload namespace, and is the only container with Kubernetes access.

Before they start, an init container creates the database schema `orbit_<session>`. It uses a
public PostgreSQL image, pinned by digest, because no ORBIT image has `psql`. The cluster
needs that image in its cache or access to its registry; `--psql-image` names another.

## Use

Keep the contract, access files and images in a private folder outside any checkout.

```bash
# 1. Build. Uses the commit only; uncommitted edits are ignored.
python3 scripts/tenant/orbit_tenant.py build --rev <40-character commit> --out <folder>

# 2. The platform operator stages the four archives, then issues the contract and access.
#    The digests reported by staging must equal those in images.json.

# 3. Look at the manifest, then deploy it.
python3 scripts/tenant/orbit_tenant.py render --contract contract.json \
  --images <folder>/images.json --session blue --access-group <group>
python3 scripts/tenant/orbit_tenant.py deploy --contract contract.json \
  --images <folder>/images.json --session blue --access-group <group> --kubeconfig <installer>

# 4. Compare what runs with images.json (reads only).
python3 scripts/tenant/orbit_tenant.py check --contract contract.json \
  --images <folder>/images.json --session blue --operator-kubeconfig <operator>

# 5. Stop every worker in ORBIT, then remove the session.
python3 scripts/tenant/orbit_tenant.py remove --contract contract.json --session blue \
  --confirm blue --kubeconfig <installer> --operator-kubeconfig <operator>
```

Tenant access cannot list pods, so `check` and the idle test in `remove` need the platform's
own access. The script only reads with it.

**Access group.** `--access-group` is the group that the sign-in service puts in the `groups`
claim. Its members become Owner and everyone else is refused. It is not the contract's
`identity.accessGroup`. With a wrong value nobody can sign in.

**Workers.** `deploy` prints the image and version for a worker profile. Set CPU and memory in
the profile, because the namespace default can be too small for a worker.

## Rules it keeps

- A full commit is required, and images are referenced by digest.
- One session at a time. A Deployment of another session or another owner is never changed.
- Only the tenant's own installer access can deploy or remove. The default `kubectl`
  configuration is never used.
- `remove` refuses while anything runs in the workload namespace. It keeps the database schema
  and the images.
- Failures show reasons, never settings.

## Limits

- `linux/arm64` only. The commit must contain the arm64 launcher image.
- Migrations only go forward. Use a new session name for an older commit.
- Worker logs and single-execution Jobs need permissions that the tenant lacks. A worker that
  crashes or cannot pull its image stays `starting`.
- Stored credentials are encrypted with the cookie value of the sign-in binding. They become
  unreadable when the platform rotates it. Use synthetic data only.
- The contract's own member list (`identity.eligibilityConfigMap`) is not enforced. Everyone in
  the access group becomes Owner, and removing someone from that list does not lock them out.
- `/healthz`, `/readyz`, `/docs` and `/a2a` of the API are not reachable from outside.
- It does not test the Helm chart, NATS, network policies or `linux/amd64`.

## Tests

```bash
python3 scripts/tenant/test_orbit_tenant.py
```

They use a temporary Git repository and stand-ins for Docker and `kubectl`.
`contract.example.json` is invented.
