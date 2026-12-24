import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// Runs scripts/deploy.sh with stand-ins for kubectl and helm and returns the values files
// that helm was given after the operator's own.
function deploy(owner) {
  const dir = mkdtempSync(join(tmpdir(), 'orbit-deploy-'));
  const program = (name, body) => {
    writeFileSync(join(dir, name), '#!/usr/bin/env bash\n' + body);
    chmodSync(join(dir, name), 0o755);
  };
  program('kubectl', `case "$*" in
  *jsonpath=*managed-by*release-name*) printf '%s' "$OWNER" ;;
  *jsonpath={.data.worker-token}*) printf 'orbit_wk_fixture' | base64 ;;
  *) ;;
esac
`);
  program('helm', `while (( $# )); do
  if [[ $1 == -f && $2 != values-own.yaml ]]; then cat "$2"; fi
  shift
done
`);
  try {
    const result = spawnSync('bash', ['scripts/deploy.sh'], {
      encoding: 'utf8',
      env: { PATH: dir + ':' + process.env.PATH, TMPDIR: dir, OWNER: owner, KUBE_CONTEXT: 'none', VALUES: 'values-own.yaml' },
    });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('deploy.sh reuses worker tokens only from the Secret that this release made', () => {
  assert.match(deploy('Helm/orbit/orbit'), /worker:\n {2}token: 'orbit_wk_fixture'/);
  // The operator's Secret, a copy of a Secret of another release, and one of another namespace.
  for (const owner of ['//', 'Helm//', 'Helm/other/orbit', 'Helm/orbit/other']) {
    assert.doesNotMatch(deploy(owner), /token/, owner);
  }
});
