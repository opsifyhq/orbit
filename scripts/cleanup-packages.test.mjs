import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';

const modern = spawnSync('bash', ['-c', '(( BASH_VERSINFO[0] >= 4 ))']).status === 0;

// Runs the clean-up with stand-ins for gh and git. Every package has one old version.
// `broken` is a part of the gh arguments, or `git`, that fails.
function cleanup(broken) {
  const dir = mkdtempSync(path.join(tmpdir(), 'orbit-cleanup-'));
  const program = (name, body) => {
    writeFileSync(path.join(dir, name), '#!/usr/bin/env bash\n' + body);
    chmodSync(path.join(dir, name), 0o755);
  };
  program('git', '[[ $BROKEN != git ]] || exit 1\necho v1.0.0\n');
  program('gh', `if [[ -n $BROKEN && "$*" == *"$BROKEN"* ]]; then echo "gh: not found" >&2; exit 1; fi
case "$*" in
  *DELETE*) echo "\${*: -1}" >> "$DELETED" ;;
  *artifacts*) printf '7\\t2020-01-01T00:00:00Z\\n' ;;
  *) printf '1\\t2020-01-01T00:00:00Z\\t0.1.0\\n2\\t2020-01-01T00:00:00Z\\t1.0.0\\n' ;;
esac
`);
  const deleted = path.join(dir, 'deleted');
  try {
    const { status, stderr } = spawnSync('bash', ['scripts/cleanup-packages.sh'], {
      encoding: 'utf8',
      env: { PATH: dir + ':' + process.env.PATH, ORG: 'org', REPO: 'org/repo', DRY_RUN: 'false', DELETED: deleted, BROKEN: broken },
    });
    return { status, stderr, deleted: existsSync(deleted) ? readFileSync(deleted, 'utf8').trim().split('\n') : [] };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('a failed request fails the run, after the other packages were cleaned', { skip: !modern && 'needs bash 4' }, () => {
  const all = cleanup('');
  assert.equal(all.status, 0, all.stderr);
  assert.equal(all.deleted.length, 9);
  // One package cannot be listed, one version cannot be deleted, the artifacts cannot be listed.
  for (const broken of ['orbit-worker/versions?', 'orbit-worker/versions/1', 'artifacts?']) {
    const some = cleanup(broken);
    assert.equal(some.status, 1, broken);
    assert.equal(some.deleted.length, 8, broken);
  }
});

test('nothing is deleted when the releases to keep are unknown', { skip: !modern && 'needs bash 4' }, () => {
  const { status, deleted } = cleanup('git');
  assert.notEqual(status, 0);
  assert.deepEqual(deleted, []);
});
