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

# Opt-in CLI escape hatches (worker-profile allowGlab/allowGh). Pinned for reproducibility.
ARG GH_VERSION=2.105.0
ARG GH_SHA256=79e7ab5db738c48777b696e374f8b428f0647debfb424f44d2f426370407fe2f
ARG GLAB_VERSION=1.131.0
ARG GLAB_SHA256=580dbca43835b47267e512476a442f6b2e8785a82b26ccacee22bd7010662b2d
RUN curl -fsSL --retry 3 \
       "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_linux_amd64.tar.gz" \
       -o /tmp/gh.tar.gz \
    && printf '%s  /tmp/gh.tar.gz\n' "${GH_SHA256}" | sha256sum -c - \
    && tar -xzf /tmp/gh.tar.gz -C /tmp \
    && install -m 0755 "/tmp/gh_${GH_VERSION}_linux_amd64/bin/gh" /usr/local/bin/gh \
    && curl -fsSL --retry 3 \
       "https://gitlab.com/gitlab-org/cli/-/releases/v${GLAB_VERSION}/downloads/glab_${GLAB_VERSION}_linux_amd64.tar.gz" \
       -o /tmp/glab.tar.gz \
    && printf '%s  /tmp/glab.tar.gz\n' "${GLAB_SHA256}" | sha256sum -c - \
    && tar -xzf /tmp/glab.tar.gz -C /tmp \
    && install -m 0755 /tmp/bin/glab /usr/local/bin/glab \
    && rm -f /tmp/gh.tar.gz /tmp/glab.tar.gz \
    && gh --version && glab --version

# Tested version: OpenCode v2.3.0 (see crates/orbit-harness/tests/opencode_e2e.rs).
# OPENCODE_SHA256 covers x64; override it as well when changing OPENCODE_ARCH.
ARG OPENCODE_VERSION=2.3.0
ARG OPENCODE_ARCH=x64
ARG OPENCODE_SHA256=fc0f81522aceeabac47693d88389efa2bc517ce74c2c38fd6967819fcc6e4d3b
RUN mkdir -p /usr/local/lib/opencode \
      /home/orbit/.local/share/opencode \
      /home/orbit/.config/opencode \
      /home/orbit/.cache \
    && curl -fsSL --retry 3 \
       "https://github.com/anomalyco/opencode/releases/download/v${OPENCODE_VERSION}/opencode-linux-${OPENCODE_ARCH}.tar.gz" \
       -o /tmp/opencode.tar.gz \
    && printf '%s  /tmp/opencode.tar.gz\n' "${OPENCODE_SHA256}" | sha256sum -c - \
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
