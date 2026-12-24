# syntax=docker/dockerfile:1.7
# Optional worker launcher: Docker socket or namespaced Kubernetes workload RBAC.
FROM rust:1.100-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS builder
WORKDIR /app
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY services ./services
RUN cargo build --release --locked -p orbit-launcher

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
# TARGETARCH (set by BuildKit) picks the amd64 or arm64 releases; each has its own checksum.
ARG TARGETARCH
ARG DOCKER_VERSION=29.10.1
ARG DOCKER_SHA256=061642059fa7f2ed9b2f04a327a951cff4249585cf04b2661c2a6539197c9962
ARG DOCKER_SHA256_ARM64=a38c8a9ef6d17bce07499bfd3a3688542274769dc3b4f75c06ea2705fe65053e
ARG KUBECTL_VERSION=v1.35.11
ARG KUBECTL_SHA256=eeddea383a302f9a633a292af1d886054c7cf152fb407f827f12bfe286dc46d6
ARG KUBECTL_SHA256_ARM64=e69973a0b8c23412f2f6bba6a91b98579a1787c4d731fb4cb5987ba273763318
RUN case "${TARGETARCH:-amd64}" in \
      amd64) arch=amd64; docker_arch=x86_64; docker_sha="${DOCKER_SHA256}"; kubectl_sha="${KUBECTL_SHA256}" ;; \
      arm64) arch=arm64; docker_arch=aarch64; docker_sha="${DOCKER_SHA256_ARM64}"; kubectl_sha="${KUBECTL_SHA256_ARM64}" ;; \
      *) echo "unsupported TARGETARCH ${TARGETARCH}" >&2; exit 1 ;; \
    esac \
    && apt-get update \
    && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL "https://download.docker.com/linux/static/stable/${docker_arch}/docker-${DOCKER_VERSION}.tgz" \
       -o /tmp/docker.tgz \
    && printf '%s  /tmp/docker.tgz\n' "${docker_sha}" | sha256sum -c - \
    && tar -xzf /tmp/docker.tgz --strip-components=1 -C /usr/local/bin docker/docker \
    && curl -fsSL "https://dl.k8s.io/release/${KUBECTL_VERSION}/bin/linux/${arch}/kubectl" \
       -o /tmp/kubectl \
    && printf '%s  /tmp/kubectl\n' "${kubectl_sha}" | sha256sum -c - \
    && install -m 0755 /tmp/kubectl /usr/local/bin/kubectl \
    && rm -f /tmp/docker.tgz /tmp/kubectl \
    && groupadd --gid 10001 orbit \
    && useradd --uid 10001 --gid 10001 --create-home --home-dir /home/orbit --shell /usr/sbin/nologin orbit
COPY --from=builder /app/target/release/orbit-launcher /usr/local/bin/orbit-launcher
USER 10001:10001
EXPOSE 8090
ENV ORBIT_LAUNCHER_ADDR=0.0.0.0:8090
ENTRYPOINT ["/usr/local/bin/orbit-launcher"]
