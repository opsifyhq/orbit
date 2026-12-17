import { test } from 'node:test';
import { strict as assert } from 'node:assert';
import { createHash, randomBytes } from 'node:crypto';
import { spawnSync } from 'node:child_process';

test('render rejects a changed master key without echoing it', () => {
  const key = randomBytes(32).toString('base64');
  const pin = createHash('sha256').update(key).digest('hex');
  for (const valid of [false, true]) {
    const input = JSON.stringify({ secrets: { masterKey: key, masterKeySha256: valid ? pin : '0'.repeat(64) } });
    const result = spawnSync('helm', ['template', 'orbit', 'deploy/helm/orbit',
      '--set', 'ingress.enabled=false', '-f', '-'], { input, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.ok(!result.stderr.includes(key));
    assert.equal(result.status, valid ? 0 : 1);
    if (!valid) assert.match(result.stderr, /masterKeySha256/);
  }
});
