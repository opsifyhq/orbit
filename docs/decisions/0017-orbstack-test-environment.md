# 0017 — OrbStack as the local test environment on macOS

- Status: Accepted and implemented (`make k8s-up`, `scripts/orbstack/`).
- Date: 2026-12-08

## Context

Several parts of ORBIT could only be tested on the shared microk8s cluster or against real
accounts:

- real harness runs (OpenCode, Pi);
- connector and output calls (GitHub, GitLab, Telegram, X, webhooks);
- the Helm chart, the launcher and Jobs mode.

`AGENTS.md` names kind or k3d for cluster validation. Neither was installed on the
maintainer's Apple Silicon Mac, which already runs OrbStack as its Docker engine.

## Decision

Use OrbStack's own features for an opt-in local test environment
([guide](../development/orbstack.md)):

- **Harness workers:** OpenCode and Pi run as Compose services next to the existing stack.
  The worker Dockerfiles select amd64 or arm64 binaries from BuildKit's `TARGETARCH`, with
  a pinned checksum per architecture in `versions.json`.
- **Fake services:** one WireMock container answers as GitHub, GitLab, Telegram and X, and
  receives webhooks. It is reached by its Compose service name, so the outbound policy
  needs no exemption. On the Mac it is reached by its OrbStack name, `*.orb.local`.
- **Kubernetes:** OrbStack's built-in cluster (`orb start k8s`). It runs local images
  without a registry, and the Mac reaches its Services by their `*.svc.cluster.local`
  names without an ingress or port forwarding.

kind and k3d still work with the chart; this adds a faster path, it does not replace them.
microk8s stays the shared deployment target.

## Consequences

- The Kubernetes and `*.orb.local` conveniences need OrbStack, so they are macOS-only. The
  Compose overlays work with any Docker engine; only the `*.orb.local` URL in the helper
  output is OrbStack-specific.
- Container images now build natively on arm64, which changes the published amd64 images
  only in how the architecture is chosen. Their binaries and checksums are unchanged.
- `scripts/orbstack/k8s.sh` refuses any kube context other than `orbstack`.
- Starting or stopping OrbStack's cluster restarts OrbStack's Docker engine, and with it
  every running container on the Mac.
