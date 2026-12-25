import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';

function render(extra) {
  const chart = 'deploy/helm/orbit';
  const r = spawnSync('helm', ['template', 'orbit', chart, '--kube-version', '1.30.0',
    '-f', chart + '/values-offline.example.yaml', '--set', 'postgresql.password=test',
    '--show-only', 'templates/networkpolicy.yaml', ...extra], { encoding: 'utf8' });
  assert.ifError(r.error);
  return r;
}

test('allowlist mode closes metrics unless a scraper is selected', () => {
  const closed = render([]);
  assert.equal(closed.status,0,closed.stderr);
  assert.ok(!closed.stdout.includes('port: 9090'));
  assert.ok(/protocol: TCP\s+port: 53/.test(closed.stdout));
  assert.ok(/protocol: UDP\s+port: 53/.test(closed.stdout));
  const open = render(['--set','monitoring.allowFrom[0].podSelector.matchLabels.role=scraper']);
  assert.equal(open.status,0,open.stderr);
  assert.ok(open.stdout.includes('port: 9090') && open.stdout.includes('role: scraper'));
});

test('allowlist mode rejects accidentally open destinations and missing ports', () => {
  for (const setting of ['networkPolicy.worker.extraEgress=[{}]',
    'networkPolicy.api.extraEgress=[{"to":[{"ipBlock":{"cidr":"0.0.0.0/0"}}],"ports":[{"port":443}]}]',
    'networkPolicy.web.restrictEgress=false', 'networkPolicy.dns.to=[]']) {
    const result = render(['--set-json',setting]);
    assert.equal(result.status,1);
    assert.match(result.stderr,/networkPolicy/);
  }
});

test('the outbound settings reach every process that makes requests, in open mode too', () => {
  for (const [mode, extra] of [
    ['open', ['--set', 'worker.token=test,opencodeWorker.token=test,piWorker.token=test']],
    ['allowlist', ['-f', 'deploy/helm/orbit/values-offline.example.yaml']],
  ]) {
    const result = spawnSync('helm', ['template', 'orbit', 'deploy/helm/orbit', '--kube-version', '1.30.0', ...extra,
      '--set', 'ingress.enabled=false,postgresql.password=test',
      '--set', 'worker.enabled=true,opencodeWorker.enabled=true,piWorker.enabled=true',
      '--set', 'outbound.allowPrivate=false,outbound.allowedHosts=gitlab.site.example'], { encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
    const deployments = new Map(result.stdout.split(/^---$/m).filter(doc => /^kind: Deployment$/m.test(doc))
      .map(doc => [doc.match(/^  name: (\S+)$/m)[1], doc]));
    for (const name of ['orbit-api', 'orbit-launcher', 'orbit-worker', 'orbit-worker-opencode', 'orbit-worker-pi']) {
      const env = variable => deployments.get(name)?.match(new RegExp(`- name: ${variable}\\n\\s+value: "(.*)"`))?.[1];
      assert.equal(env('ORBIT_OUTBOUND_MODE'), mode, name);
      assert.equal(env('ORBIT_OUTBOUND_ALLOW_PRIVATE'), 'false', name);
      assert.equal(env('ORBIT_OUTBOUND_ALLOWED_HOSTS'), 'gitlab.site.example', name);
    }
  }
});
