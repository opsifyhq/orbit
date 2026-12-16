#!/usr/bin/env bash
# Run after building the workspace. Do not select any live provider tests.
set -euo pipefail
unset ORBIT_TEST_DATABASE_URL ORBIT_TEST_KUBECONFIG ORBIT_TEST_KUBECTL_CONTEXT
# CI=true intentionally requires a database in the separate integration step.
unset CI
cargo test --workspace --locked --offline

# Verify both flags on the actual Kubernetes live binary. An ordinary run must
# ignore these tests. Explicit selection without configuration must fail before
# the first request, even when a local default context exists.
live=(cargo test --locked --offline -p orbit-kubernetes --test live)
for name in client_certificate_kubeconfig_lists_namespaces namespace_scan_finds_failed_pod_warning_event_and_logs; do
    output=$("${live[@]}" "$name" -- --exact)
    grep -Fq "test $name ... ignored" <<<"$output" || exit 1
    if output=$("${live[@]}" "$name" -- --ignored --exact 2>&1) ||
        ! grep -Fq 'set ORBIT_TEST_KUBECONFIG before selecting' <<<"$output"; then
        echo "Expected $name to reject missing cluster configuration" >&2
        exit 1
    fi
done
