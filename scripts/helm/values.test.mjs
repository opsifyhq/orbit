import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync, execFileSync } from 'node:child_process';
import { cpSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { CHART_KEYS, FULL_REFERENCE_KEYS, siteValues } from '../offline-bundle.mjs';

const chart = 'deploy/helm/orbit';
function render(path, overrides, problem, input = '', flags = []) {
  const args = ['template', 'check', path, '--kube-version', '1.30.0', '--set', 'ingress.enabled=false',
    ...flags, ...(input ? ['-f', '-'] : []), ...(overrides ? ['--set', overrides] : [])];
  const result = spawnSync('helm', args, { input, encoding: 'utf8' });
  assert.ifError(result.error);
  assert.doesNotMatch(result.stderr, /sensitive-test-marker/);
  if (problem) {
    assert.equal(result.status, 1, problem.source);
    assert.match(result.stderr, problem);
  } else assert.equal(result.status, 0, result.stderr);
  return result.stdout;
}

test('overrides, optional nulls, extensions and released values survive', () => {
  for (const file of ['values.yaml', 'values-prod.example.yaml', 'values-orbstack.yaml']) {
    render(chart, '', null, '', ['-f', join(chart, file)]);
  }
  const old = execFileSync('git', ['show', 'v0.42.0:deploy/helm/orbit/values.yaml'], { encoding: 'utf8' });
  assert.match(render(chart, 'api.replicas=3,api.autoMigrate=false,monitoring.port=0', null, old), /replicas: 3/);
  render(chart, 'worker.enabled=true,worker.token=fixture,launcher.enabled=false', null,
    'podAnnotations: {example.org/test: "true"}\nnodeSelector: null\napi: {tag: ""}');
  const images = [...Object.keys(CHART_KEYS), ...Object.keys(FULL_REFERENCE_KEYS)]
    .map(name => ({ name, tag: '1.0', digest: 'sha256:' + 'a'.repeat(64) }));
  render(chart, 'postgresql.password=fixture,ingress.enabled=true', null,
    siteValues({ images }, 'mirror.example.org/orbit'), ['-f', join(chart, 'values-offline.example.yaml')]);
});

test('reject invalid fields before rendering', () => {
  for (const [value, error] of [
    ['auth.dev.allowAnon=true', /allowAnon/], ['images.requireDigests=true', /requireDigests/],
    ['api.port=65536', /api.port/], ['worker.enabled=nope', /worker.enabled/],
    ['api.resources.requests.cpu=invalid', /resources.requests.cpu/], ['postgresql.storage=-1', /storage/],
    ['imagePullSecrets[0]=invalid', /imagePullSecrets/], ['api.digest=bad', /api.digest/],
    ['worker.concurrency=0', /concurrency/], ['imagePullPolicy=Sometimes', /imagePullPolicy/],
    ['auth.mode=invalid', /auth.mode/], ['ingress.host=http://invalid', /ingress.host/],
  ]) render(chart, value, error);
});

test('critical checks survive removal of the schema on all supported Helm versions', t => {
  const dir = mkdtempSync(join(tmpdir(), 'orbit-schema-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  cpSync(chart, dir, { recursive: true });
  rmSync(join(dir, 'values.schema.json'));
  for (const path of [chart, dir]) {
    for (const [value, error] of [
      ['externalDatabase.enabled=true,externalDatabase.url=sensitive-test-marker', /postgresql.enabled/],
      ['externalDatabase.enabled=true,postgresql.enabled=false,externalDatabase.existingSecret=db,externalDatabase.url=sensitive-test-marker', /externalDatabase.enabled/],
      ['externalNats.enabled=true,externalNats.url=sensitive-test-marker', /nats.enabled/],
      ['secrets.existingSecret=shared', /secrets.create/],
      ['license.existingSecret=shared,license.value=sensitive-test-marker', /license.existingSecret/],
      ['ingress.enabled=true', /allowAnonymous/], ['monitoring.port=8080', /monitoring.port/],
      ['networkPolicy.enabled=true', /monitoring.port/],
      ['images.requireDigest=true,platform.seedWorkerProfile=false,launcher.admissionPolicy.enabled=false', /admission policy|has no digest/],
      ['worker.enabled=true,worker.token=fixture,worker.harnesses=', /worker.harnesses/],
    ]) render(path, value, error);
  }
});

test('a name too long for a Service that renders is refused, and only then', () => {
  const name = length => 'fullnameOverride=' + 'a'.repeat(length);
  render(chart, name(52), null);
  render(chart, name(53), /-postgresql has 64 characters.*fullnameOverride/);
  const external = ',postgresql.enabled=false,externalDatabase.enabled=true,externalDatabase.url=postgres://db/orbit';
  render(chart, name(54) + external, null);
  render(chart, name(55) + external, /-launcher has 64 characters/);
  render(chart, name(58) + external + ',launcher.enabled=false', null);
  render(chart, name(59) + external + ',launcher.enabled=false', /-nats has 64 characters/);
});

test('the launcher takes its own extra variables and the log format', () => {
  const launcher = values => render(chart, values, null, '', ['--show-only', 'templates/launcher.yaml']);
  const output = launcher('platform.logFormat=json,launcher.extraEnv[0].name=RUST_LOG,launcher.extraEnv[0].value=debug,extraEnv[0].name=API_ONLY,extraEnv[0].value=x');
  assert.match(output, /- name: ORBIT_LOG_FORMAT\n\s+value: "json"/);
  assert.match(output, /- name: RUST_LOG\n\s+value: debug/);
  // Shared extra variables can hold a credential the launcher has no use for.
  assert.doesNotMatch(output, /API_ONLY/);
});
