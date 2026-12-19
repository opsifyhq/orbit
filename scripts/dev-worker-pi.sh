#!/usr/bin/env bash
# Run a host-side Pi worker against the local Compose stack. Uses the Pi CLI and auth
# installed on this machine. For per-execution containers, build a Pi worker image.
set -euo pipefail
cd "$(dirname "$0")/.."

# The worker talks only to the API (ORBIT_API_URL, default http://localhost:8080) with
# ORBIT_WORKER_TOKEN, exported or from .env; it never reads the database, NATS or the
# master key. See "Host workers need their own token" in docs/development/local.md.

export ORBIT_ENV="${ORBIT_ENV:-development}"
export ORBIT_WORKER_HARNESSES="${ORBIT_WORKER_HARNESSES:-pi}"
export ORBIT_WORKER_TARGET="${ORBIT_WORKER_TARGET:-local}"
export ORBIT_WORKER_POLL_MS="${ORBIT_WORKER_POLL_MS:-300}"
export ORBIT_WORKER_CONCURRENCY="${ORBIT_WORKER_CONCURRENCY:-2}"
export ORBIT_WORKSPACE_ROOT="${ORBIT_WORKSPACE_ROOT:-/tmp/orbit-workspaces}"
export ORBIT_MCP_BROKER_BIN="${ORBIT_MCP_BROKER_BIN:-$PWD/target/debug/orbit-worker}"

cargo build -p orbit-worker
exec cargo run -p orbit-worker
