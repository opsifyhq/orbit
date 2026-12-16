#!/usr/bin/env bash
# Inspect tracked sources, including inline Rust tests. Report filenames only.
# Keep private IP literals available for address classification tests.
set -eu
cd "$(dirname "$0")/.."
if git grep -IlE '(/Users/|[A-Za-z]:[\\]+Users[\\]+|/home/[^/[:space:]]+/\.kube/|([[:alnum:]_-]+\.)+local(:[0-9]+|/)|\.kube/config)' -- \
    '*.rs' '*.test.*' '*.spec.*' 'scripts/review/*' '.github/workflows/*' '*/tests/*'; then
    echo "Use a synthetic endpoint, temporary directory or explicitly supplied test configuration." >&2
    exit 1
else
    status=$?
    [[ $status == 1 ]] || exit "$status"
fi
