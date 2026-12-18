import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';

function render(overrides, expected) {
  const r = spawnSync('helm', ['template', 'orbit', 'deploy/helm/orbit', '--kube-version', '1.30.0',
    '--set', 'ingress.enabled=false,' + overrides], { encoding: 'utf8' });
  assert.ifError(r.error);
  assert.ok(!r.stderr.includes('sensitive-marker'));
  if (expected) {
    assert.equal(r.status, 1);
    assert.match(r.stderr, expected);
  } else assert.equal(r.status, 0, r.stderr);
  return r.stdout;
}

test('disabled NATS uses memory only for single-replica development', () => {
  const out = render('nats.enabled=false');
  assert.ok(out.includes('value: "memory"') && !out.includes('ORBIT_NATS_URL'));
  assert.ok(!out.includes('name: orbit-nats'));
  render('nats.enabled=false,api.replicas=2', /Memory events/);
  render('nats.enabled=false,platform.environment=production', /Memory events/);
});

test('reject incomplete and conflicting references without showing values', () => {
  const bus = 'nats.enabled=false,externalNats.enabled=true';
  render(bus, /externalNats.url/);
  render(bus + ',externalNats.existingSecret=bus,externalNats.url=nats://sensitive-marker', /externalNats.url/);
  render(bus + ',externalNats.url=nats://user:sensitive-marker@example.org', /credential-free/);
  render('externalDatabase.urlKey=uri', /externalDatabase.urlKey/);
  render('postgresql.enabled=false,externalDatabase.enabled=true,externalDatabase.url=sensitive-marker', /connection URI/);
  const external = render(bus + ',externalNats.existingSecret=bus,externalNats.urlKey=uri,postgresql.enabled=false,externalDatabase.enabled=true,externalDatabase.existingSecret=db');
  assert.ok(external.includes('name: "bus"') && external.includes('key: "uri"'));
  assert.ok(!external.includes('kind: PersistentVolumeClaim'));
  assert.ok(external.includes('ORBIT_DATABASE_SSLMODE'));
});

test('encode bundled URI components without changing the database password', () => {
  const out = render('postgresql.password=a@b+c:d/%');
  assert.ok(out.includes('a%40b%2Bc%3Ad%2F%25'));
  assert.ok(out.includes('value: "a@b+c:d/%"'));
});
