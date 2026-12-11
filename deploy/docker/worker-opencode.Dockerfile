# syntax=docker/dockerfile:1.7
# OpenCode-enabled execution worker.
#
# The base worker image is extended with the OpenCode CLI (not bundled into the control
# plane). In Kubernetes this runs as a separate Deployment with
# ORBIT_WORKER_HARNESSES=opencode so only this image claims OpenCode executions.
ARG WORKER_BASE=orbit-worker:latest
FROM ${WORKER_BASE}

USER root
# jq, netcat-openbsd and ripgrep are the core tools every harness worker has (ADR 0018).
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl git \
        jq netcat-openbsd ripgrep \
    && rm -rf /var/lib/apt/lists/*

# Opt-in CLI escape hatches (worker-profile allowGlab/allowGh). Pinned for reproducibility;
# TARGETARCH (set by BuildKit) picks the amd64 or arm64 release and its checksum.
ARG TARGETARCH
ARG GH_VERSION=2.107.0
ARG GH_SHA256=3ff57ee1d323cf8ccb836f8fa4e59b9490aec0ebf596478e90f2ddd796bbb270
ARG GH_SHA256_ARM64=2aa49071b5cc4665ae6f3af7d513f874fa9a648daf0aa4107f0630444ffbca1f
ARG GLAB_VERSION=1.138.0
ARG GLAB_SHA256=e05114f037d4d93a80003c410473c271421808c2939163d490fc30d4107d9971
ARG GLAB_SHA256_ARM64=568c4b073c3d5c3740e03652e54fdd879424108571c5d4b91313ad1ca2143f93
RUN set -eu; \
    case "${TARGETARCH}" in \
      amd64) arch=amd64; gh_sha="${GH_SHA256}"; glab_sha="${GLAB_SHA256}" ;; \
      arm64) arch=arm64; gh_sha="${GH_SHA256_ARM64}"; glab_sha="${GLAB_SHA256_ARM64}" ;; \
      *) echo "unsupported TARGETARCH ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl -fsSL --retry 3 \
       "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_linux_${arch}.tar.gz" \
       -o /tmp/gh.tar.gz \
    && printf '%s  /tmp/gh.tar.gz\n' "${gh_sha}" | sha256sum -c - \
    && tar -xzf /tmp/gh.tar.gz -C /tmp \
    && install -m 0755 "/tmp/gh_${GH_VERSION}_linux_${arch}/bin/gh" /usr/local/bin/gh \
    && curl -fsSL --retry 3 \
       "https://gitlab.com/gitlab-org/cli/-/releases/v${GLAB_VERSION}/downloads/glab_${GLAB_VERSION}_linux_${arch}.tar.gz" \
       -o /tmp/glab.tar.gz \
    && printf '%s  /tmp/glab.tar.gz\n' "${glab_sha}" | sha256sum -c - \
    && tar -xzf /tmp/glab.tar.gz -C /tmp \
    && install -m 0755 /tmp/bin/glab /usr/local/bin/glab \
    && rm -f /tmp/gh.tar.gz /tmp/glab.tar.gz \
    && gh --version && glab --version

# Tested version: OpenCode v2.3.0 (see crates/orbit-harness/tests/opencode_e2e.rs).
# TARGETARCH picks the x64 or arm64 release; each has its own pinned checksum.
ARG OPENCODE_VERSION=2.3.0
ARG OPENCODE_SHA256=fc0f81522aceeabac47693d88389efa2bc517ce74c2c38fd6967819fcc6e4d3b
ARG OPENCODE_SHA256_ARM64=3207fb5cdec448d479242c0f1a14f4f7bdfcad3a79209b5eb8f9003725e93711
RUN set -eu; \
    case "${TARGETARCH}" in \
      amd64) arch=x64; sha="${OPENCODE_SHA256}" ;; \
      arm64) arch=arm64; sha="${OPENCODE_SHA256_ARM64}" ;; \
      *) echo "unsupported TARGETARCH ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    mkdir -p /usr/local/lib/opencode \
      /home/orbit/.local/share/opencode \
      /home/orbit/.config/opencode \
      /home/orbit/.cache \
    && curl -fsSL --retry 3 \
       "https://github.com/anomalyco/opencode/releases/download/v${OPENCODE_VERSION}/opencode-linux-${arch}.tar.gz" \
       -o /tmp/opencode.tar.gz \
    && printf '%s  /tmp/opencode.tar.gz\n' "${sha}" | sha256sum -c - \
    && tar -xzf /tmp/opencode.tar.gz -C /usr/local/bin opencode \
    && chmod 0755 /usr/local/bin/opencode \
    && rm -f /tmp/opencode.tar.gz \
    && chown -R 10001:10001 /home/orbit \
    && opencode --version

ENV HOME=/home/orbit \
    XDG_DATA_HOME=/home/orbit/.local/share \
    XDG_CONFIG_HOME=/home/orbit/.config \
    XDG_CACHE_HOME=/home/orbit/.cache \
    ORBIT_WORKER_HARNESSES=opencode

USER 10001:10001
ENTRYPOINT ["/usr/local/bin/orbit-worker"]
