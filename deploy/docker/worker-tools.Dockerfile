# syntax=docker/dockerfile:1.7
# ORBIT worker tools (ADR 0018): the catalog binaries a worker profile can add. The
# launcher copies the selected ones into a volume mounted read-only at /opt/orbit/bin in
# the worker (an init container on Kubernetes, a one-shot container on Docker).
# Versions and checksums come from versions.json (`workerTools`); keep them in sync with
# `node scripts/sync-external-versions.mjs`.
FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS fetch
ARG TARGETARCH
ARG YQ_VERSION=4.54.3
ARG YQ_SHA256_AMD64=129534601871538efe0ba4c5e62a34fb1d5f469bcb975c4fddeb467d82974973
ARG YQ_SHA256_ARM64=89f69310b61b68d1245065a1241d1fc843f7a36cd6103ffd77ad987613bd1b67
ARG KUBECTL_VERSION=1.37.3
ARG KUBECTL_SHA256_AMD64=9a1b55af2795b25dd288dbef62387db9b5530087ab918d28c6ad067f2e3cb07c
ARG KUBECTL_SHA256_ARM64=da160b41491cc5c5e575d78bb665810fb900f70fad666d834094b24ec56d304f
ARG HELM_VERSION=4.3.3
ARG HELM_SHA256_AMD64=6cdf79e68da335e67f615c89c9ff090ff4733dbfef5ee8fd5f93ffbdd7460656
ARG HELM_SHA256_ARM64=4df87b2eb63600185b960efb3eb16524e4cc50a0165555943639fae4ca462637
ARG TOFU_VERSION=1.13.11
ARG TOFU_SHA256_AMD64=a1a6709a90d0e83a8ad8108df9a1aeec7e9d33127670e5a4ccbe244125a79e44
ARG TOFU_SHA256_ARM64=f161e2190a1b1c743748bc73acb2a0d9f139e01334d10fbf5213ced0cf7484aa
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
# Each download is checked against its pinned SHA-256 before anything is unpacked.
RUN set -eu; \
    arch="${TARGETARCH:-amd64}"; \
    case "$arch" in amd64|arm64) ;; *) echo "unsupported architecture $arch" >&2; exit 1 ;; esac; \
    pick() { if [ "$arch" = amd64 ]; then echo "$1"; else echo "$2"; fi; }; \
    fetch() { curl -fsSL --retry 3 "$1" -o "$2" && printf '%s  %s\n' "$3" "$2" | sha256sum -c -; }; \
    mkdir -p /opt/orbit/tools/yq /opt/orbit/tools/kubectl /opt/orbit/tools/helm /opt/orbit/tools/tofu /tmp/x; \
    fetch "https://github.com/mikefarah/yq/releases/download/v${YQ_VERSION}/yq_linux_${arch}" /tmp/yq \
      "$(pick "$YQ_SHA256_AMD64" "$YQ_SHA256_ARM64")"; \
    install -m 0755 /tmp/yq /opt/orbit/tools/yq/yq; \
    fetch "https://dl.k8s.io/release/v${KUBECTL_VERSION}/bin/linux/${arch}/kubectl" /tmp/kubectl \
      "$(pick "$KUBECTL_SHA256_AMD64" "$KUBECTL_SHA256_ARM64")"; \
    install -m 0755 /tmp/kubectl /opt/orbit/tools/kubectl/kubectl; \
    fetch "https://get.helm.sh/helm-v${HELM_VERSION}-linux-${arch}.tar.gz" /tmp/helm.tar.gz \
      "$(pick "$HELM_SHA256_AMD64" "$HELM_SHA256_ARM64")"; \
    tar -xzf /tmp/helm.tar.gz -C /tmp/x; \
    install -m 0755 "/tmp/x/linux-${arch}/helm" /opt/orbit/tools/helm/helm; \
    fetch "https://github.com/opentofu/opentofu/releases/download/v${TOFU_VERSION}/tofu_${TOFU_VERSION}_linux_${arch}.tar.gz" /tmp/tofu.tar.gz \
      "$(pick "$TOFU_SHA256_AMD64" "$TOFU_SHA256_ARM64")"; \
    tar -xzf /tmp/tofu.tar.gz -C /tmp/x tofu; \
    install -m 0755 /tmp/x/tofu /opt/orbit/tools/tofu/tofu; \
    rm -rf /tmp/x /tmp/yq /tmp/kubectl /tmp/helm.tar.gz /tmp/tofu.tar.gz; \
    /opt/orbit/tools/yq/yq --version; \
    /opt/orbit/tools/kubectl/kubectl version --client; \
    /opt/orbit/tools/helm/helm version --short; \
    /opt/orbit/tools/tofu/tofu version

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
COPY --from=fetch /opt/orbit/tools /opt/orbit/tools
COPY deploy/docker/orbit-copy-tools.sh /usr/local/bin/orbit-copy-tools
# /opt/orbit/bin belongs to the worker user, so a new Docker volume mounted there (which
# takes this directory's owner) is writable by the copy and read-only for the worker.
RUN chmod 0755 /usr/local/bin/orbit-copy-tools \
    && mkdir -p /opt/orbit/bin \
    && chown 10001:10001 /opt/orbit/bin
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/orbit-copy-tools"]
