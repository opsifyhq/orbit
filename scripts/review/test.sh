#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
deps=$(mktemp -d)
trap 'rm -rf "$deps"' EXIT
npm install --prefix "$deps" --ignore-scripts --no-audit --no-fund playwright@1.58.2 axe-core@4.14.1
"$deps/node_modules/.bin/playwright" install chromium
# The journeys use their own ports and databases, so CI runs them as three jobs of about
# five minutes each (.github/workflows/review.yml). Without an argument all of them run.
group="${1:-all}"
case "$group" in all | board | gitlab | conformance) ;; *) echo "unknown group: $group" >&2; exit 2 ;; esac
export NODE_PATH="$deps/node_modules"
if [[ $group == all || $group == board ]]; then
  node scripts/review/browser.cjs
  RECOVERY=1 node scripts/review/browser.cjs
  HOLD=1 node scripts/review/browser.cjs
  node scripts/review/gitlab-claims.cjs
fi
if [[ $group == all || $group == gitlab ]]; then
  node scripts/review/gitlab-intent.cjs
  node scripts/review/gitlab-checks.cjs
  node scripts/review/gitlab-review.cjs
  node scripts/review/gitlab-delivery.cjs
  node scripts/review/gitlab-sync.cjs
  node scripts/review/gitlab-recovery.cjs
  node scripts/review/broker-only.cjs
fi
if [[ $group == all || $group == conformance ]]; then
  node scripts/review/conformance.cjs
  node scripts/review/artifacts.cjs
  node scripts/review/outcomes.cjs
fi
