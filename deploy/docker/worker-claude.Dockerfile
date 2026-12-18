# syntax=docker/dockerfile:1.7
# Claude Code-enabled execution worker. The Rust worker and policy hook come from the base
# worker image; the Claude Code CLI is harness-managed and authenticates with the mounted
# harness credentials or ANTHROPIC_API_KEY.
ARG WORKER_BASE=orbit-worker:latest
FROM node:26.15-bookworm-slim@sha256:4a5807762790d6e489c993634938788d597859e636be4c5219f4f3690119ba2f AS node
FROM ${WORKER_BASE}

USER root
# jq, netcat-openbsd and ripgrep are the core tools every harness worker has (ADR 0018).
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl git libatomic1 \
        jq netcat-openbsd ripgrep \
    && rm -rf /var/lib/apt/lists/*

COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -sf /usr/local/lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -sf /usr/local/lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    && npm install -g @anthropic-ai/claude-code@2.1.337 \
    && npm cache clean --force \
    && claude --version

RUN mkdir -p /home/orbit/.claude /home/orbit/.config/claude \
    && chown -R 10001:10001 /home/orbit

ENV HOME=/home/orbit \
    ORBIT_WORKER_HARNESSES=claude_code

USER 10001:10001
ENTRYPOINT ["/usr/local/bin/orbit-worker"]
