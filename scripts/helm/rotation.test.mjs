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

test('one render with a generated launcher token has one Secret checksum', () => {
  const result = spawnSync('helm', ['template', 'orbit', 'deploy/helm/orbit', '--set', 'ingress.enabled=false,' +
    'worker.enabled=true,worker.token=a,opencodeWorker.enabled=true,opencodeWorker.token=b,piWorker.enabled=true,piWorker.token=c'],
  { encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
  const checksums = [...result.stdout.matchAll(/checksum\/config: (\S+)/g)].map(match => match[1]);
  assert.equal(checksums.length, 6);
  assert.equal(new Set(checksums).size, 1);
  assert.match(result.stdout, /^  launcher-token: "[A-Za-z0-9]{48}"$/m);
});

test('a changed dev token rolls the web proxy that injects it', () => {
  const webChecksum = (token) => {
    const result = spawnSync('helm', ['template', 'orbit', 'deploy/helm/orbit', '--set',
      `ingress.enabled=false,launcher.token=fixture,auth.dev.token=${token}`], { encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
    const web = result.stdout.split(/^---$/m)
      .find(doc => /^kind: Deployment$/m.test(doc) && /^  name: orbit-web$/m.test(doc));
    return web.match(/checksum\/config: (\S+)/)?.[1];
  };
  const before = webChecksum('first-fixture');
  assert.ok(before, 'the web Deployment carries the Secret checksum');
  assert.notEqual(webChecksum('second-fixture'), before);
});
