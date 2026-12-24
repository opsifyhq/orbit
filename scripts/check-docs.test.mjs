import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

// The script checks the tree it lies in, so it runs from a small tree of its own.
function check(page) {
  const root = mkdtempSync(path.join(tmpdir(), 'orbit-docs-'));
  try {
    mkdirSync(path.join(root, 'scripts'));
    mkdirSync(path.join(root, 'docs'));
    copyFileSync(fileURLToPath(new URL('check-docs.mjs', import.meta.url)), path.join(root, 'scripts/check-docs.mjs'));
    writeFileSync(path.join(root, 'docs/navigation.yaml'), 'sections:\n  - id: all\n    pages:\n      - path: page.md\n');
    writeFileSync(path.join(root, 'docs/page.md'), page);
    return spawnSync('node', ['scripts/check-docs.mjs'], { cwd: root, encoding: 'utf8' });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test('a link to a heading on the same page needs that heading', () => {
  const good = check('# Page\n\n[down](#the-end)\n\n## The end\n');
  assert.equal(good.status, 0, good.stderr);
  const bad = check('# Page\n\n[down](#the-ende)\n\n## The end\n');
  assert.equal(bad.status, 1);
  assert.match(bad.stderr, /docs\/page\.md:3: broken link `#the-ende` \(no heading `#the-ende` in docs\/page\.md\)/);
});
