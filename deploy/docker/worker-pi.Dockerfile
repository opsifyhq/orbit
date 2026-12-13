# syntax=docker/dockerfile:1.7
# Pi-enabled execution worker. Pi is a Node package; the Rust worker binaries come from
# the base worker image. Auth is mounted externally (PI_CODING_AGENT_DIR).
ARG WORKER_BASE=orbit-worker:latest
FROM node:26.14-bookworm-slim@sha256:c54438ba7af5c051f986abcbd084d07111a0c442343f3c27941806a4dddcb57c AS node
FROM ${WORKER_BASE}

USER root
# jq, netcat-openbsd and ripgrep are the core tools every harness worker has (ADR 0018).
# fd-find (as fdfind) backs Pi's find tool; without it Pi downloads fd from GitHub on first
# use, or in offline mode the tool fails (#708).
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl git libatomic1 \
        jq netcat-openbsd ripgrep fd-find \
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

COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -sf /usr/local/lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -sf /usr/local/lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && npm install -g @earendil-works/pi-coding-agent@1.5.2 \
    && npm cache clean --force \
    && pi --version

RUN mkdir -p /home/orbit/.pi/agent \
    && chown -R 10001:10001 /home/orbit

ENV HOME=/home/orbit \
    PI_CODING_AGENT_DIR=/home/orbit/.pi/agent \
    ORBIT_WORKER_HARNESSES=pi

USER 10001:10001
ENTRYPOINT ["/usr/local/bin/orbit-worker"]
