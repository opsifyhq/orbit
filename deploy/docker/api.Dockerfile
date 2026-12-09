# syntax=docker/dockerfile:1.7
# ORBIT control plane (orbit-api). Multi-stage, non-root, reproducible with --locked.
FROM rust:1.100-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS builder
WORKDIR /app

# Dependency layer: manifests first for better build caching.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/orbit-domain/Cargo.toml crates/orbit-domain/Cargo.toml
COPY crates/orbit-contracts/Cargo.toml crates/orbit-contracts/Cargo.toml
COPY crates/orbit-store/Cargo.toml crates/orbit-store/Cargo.toml
COPY crates/orbit-events/Cargo.toml crates/orbit-events/Cargo.toml
COPY crates/orbit-security/Cargo.toml crates/orbit-security/Cargo.toml
COPY crates/orbit-harness/Cargo.toml crates/orbit-harness/Cargo.toml
COPY crates/orbit-kubernetes/Cargo.toml crates/orbit-kubernetes/Cargo.toml
COPY crates/orbit-s3/Cargo.toml crates/orbit-s3/Cargo.toml
COPY crates/orbit-exchange/Cargo.toml crates/orbit-exchange/Cargo.toml
COPY crates/orbit-api/Cargo.toml crates/orbit-api/Cargo.toml
COPY services/api/Cargo.toml services/api/Cargo.toml
COPY services/worker/Cargo.toml services/worker/Cargo.toml
COPY services/launcher/Cargo.toml services/launcher/Cargo.toml
COPY services/license-cli/Cargo.toml services/license-cli/Cargo.toml
COPY services/mcp/Cargo.toml services/mcp/Cargo.toml
RUN mkdir -p crates/orbit-domain/src crates/orbit-contracts/src crates/orbit-store/src \
      crates/orbit-events/src crates/orbit-security/src crates/orbit-harness/src \
      crates/orbit-kubernetes/src crates/orbit-s3/src crates/orbit-exchange/src crates/orbit-api/src services/api/src services/worker/src services/launcher/src \
      services/license-cli/src services/mcp/src \
    && for d in crates/orbit-domain crates/orbit-contracts crates/orbit-store crates/orbit-events \
              crates/orbit-security crates/orbit-harness crates/orbit-kubernetes crates/orbit-s3 crates/orbit-exchange crates/orbit-api; do echo "" > "$d/src/lib.rs"; done \
    && echo "fn main() {}" > services/api/src/main.rs \
    && echo "fn main() {}" > services/worker/src/main.rs \
    && echo "fn main() {}" > services/launcher/src/main.rs \
    && echo "fn main() {}" > services/license-cli/src/main.rs \
    && echo "fn main() {}" > services/mcp/src/main.rs && echo "" > services/mcp/src/lib.rs \
    && cargo fetch --locked

COPY crates ./crates
# Documentation is embedded into orbit-api at compile time (crates/orbit-api/src/docs.rs).
COPY docs ./docs
COPY services ./services
# orbit-mcp ships in the same image: the optional control-plane MCP server (Helm
# `mcp.enabled`) runs `orbit-mcp http` from it, and `docker cp` can extract it for stdio use.
# CARGO_PROFILE=dev produces a debug build, which accepts a throwaway local license via
# ORBIT_LICENSE_PUBLIC_KEYS (docs/development/licensing.md). Release stays the default.
ARG CARGO_PROFILE=release
RUN case "$CARGO_PROFILE" in \
      release) cargo build --release --locked -p orbit-api-server --bin orbit-api -p orbit-mcp --bin orbit-mcp \
        && mkdir -p /out && cp target/release/orbit-api target/release/orbit-mcp /out/ ;; \
      dev) cargo build --locked -p orbit-api-server --bin orbit-api -p orbit-mcp --bin orbit-mcp \
        && mkdir -p /out && cp target/debug/orbit-api target/debug/orbit-mcp /out/ ;; \
      *) echo "unsupported CARGO_PROFILE: $CARGO_PROFILE (use release or dev)" >&2; exit 1 ;; \
    esac

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS harness
RUN apt-get update \
    && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 orbit \
    && useradd --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin orbit

COPY --from=builder /out/orbit-api /usr/local/bin/orbit-api
COPY --from=builder /out/orbit-mcp /usr/local/bin/orbit-mcp
USER 10001:10001
EXPOSE 8080
ENV ORBIT_HTTP_ADDR=0.0.0.0:8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1
ENTRYPOINT ["/usr/local/bin/orbit-api"]
