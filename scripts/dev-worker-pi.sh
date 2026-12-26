#!/usr/bin/env bash
# Run a host-side Pi worker against the local Compose stack. Uses the Pi CLI and auth
# installed on this machine. For per-execution containers, build a Pi worker image.
# Everything but the harness is the same as for OpenCode.
set -euo pipefail
export ORBIT_WORKER_HARNESSES="${ORBIT_WORKER_HARNESSES:-pi}"
exec "$(dirname "$0")/dev-worker-opencode.sh"
