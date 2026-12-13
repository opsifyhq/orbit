#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
deps=$(mktemp -d)
trap 'rm -rf "$deps"' EXIT
npm install --prefix "$deps" --ignore-scripts --no-audit --no-fund playwright@1.58.2
"$deps/node_modules/.bin/playwright" install chromium
NODE_PATH="$deps/node_modules" node scripts/review/browser.cjs
NODE_PATH="$deps/node_modules" RECOVERY=1 node scripts/review/browser.cjs
NODE_PATH="$deps/node_modules" HOLD=1 node scripts/review/browser.cjs
NODE_PATH="$deps/node_modules" node scripts/review/gitlab-intent.cjs
node scripts/review/gitlab-checks.cjs
NODE_PATH="$deps/node_modules" node scripts/review/gitlab-review.cjs
NODE_PATH="$deps/node_modules" node scripts/review/gitlab-delivery.cjs
NODE_PATH="$deps/node_modules" node scripts/review/gitlab-claims.cjs
NODE_PATH="$deps/node_modules" node scripts/review/gitlab-sync.cjs
NODE_PATH="$deps/node_modules" node scripts/review/gitlab-recovery.cjs
NODE_PATH="$deps/node_modules" node scripts/review/broker-only.cjs
NODE_PATH="$deps/node_modules" node scripts/review/conformance.cjs
