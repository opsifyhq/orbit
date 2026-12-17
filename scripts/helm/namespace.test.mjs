import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';

const chart = 'deploy/helm/orbit';
function render(extra, version = '1.30.0', ns = 'orbit-test') {
  const result = spawnSync('helm', [
    'template', 'orbit', chart, '--namespace', ns, '--kube-version', version,
    '--set', 'ingress.enabled=false', ...extra,
  ], { encoding: 'utf8' });
  assert.ifError(result.error);
  return result;
}

test('namespace overlay excludes launch authority and cross-namespace resources', () => {
  const overlay = ['-f', chart + '/values-namespace.yaml'];
  for (const profile of ['values.yaml', 'values-prod.example.yaml', 'values-offline.example.yaml']) {
    const args = ['-f', chart + '/' + profile, ...overlay, '--set', 'postgresql.password=test'];
    const r = render(args);
    assert.equal(r.status, 0, r.stderr);
    assert.ok(!/^kind: (?:Cluster|Role|Namespace|Validating)|^  name: orbit-(?:launcher|launched-workers)/m.test(r.stdout));
    for (const setting of ['launcher.enabled=true', 'launcher.admissionPolicy.enabled=true',
      'platform.seedWorkerProfile=true', 'monitoring.serviceMonitor.enabled=true,monitoring.serviceMonitor.namespace=other']) {
      const bad = render([...args, '--set', setting]);
      assert.equal(bad.status, 1);
      assert.match(bad.stderr, /namespaceOnly/);
    }
  }
});

test('policy render refuses unavailable v1 API for prefix restrictions and distinguishes long names', () => {
  const flags = ['--set', 'images.allowedPrefixes[0]=registry.example.org/orbit/'];
  assert.match(render(flags, '1.29.0').stderr, /ValidatingAdmissionPolicy/);
  const names = ['a', 'b'].map(suffix => {
    const ns = 'tenant-' + 'n'.repeat(48) + suffix;
    const r = render(flags, '1.30.0', ns);
    assert.equal(r.status, 0, r.stderr);
    assert.ok(r.stdout.includes('kubernetes.io/metadata.name: ' + ns));
    assert.ok(r.stdout.includes('system:serviceaccount:' + ns + ':orbit-launcher'));
    const matches = [...r.stdout.matchAll(/^  policyName: (.+)$/gm)].map(m => m[1]);
    assert.equal(matches.length, 3);
    return matches;
  });
  assert.equal(new Set(names.flat()).size, 6);
});
