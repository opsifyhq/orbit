import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';

test('only the launcher consumes a service account token, including with a custom account', () => {
  const out = execFileSync('helm', ['template', 'orbit', 'deploy/helm/orbit',
    '--kube-version', '1.30.0', '--set', [
      'ingress.enabled=false', 'serviceAccount.create=false', 'serviceAccount.name=custom',
      'worker.enabled=true', 'worker.token=fixture', 'opencodeWorker.enabled=true',
      'opencodeWorker.token=fixture', 'opencodeWorker.auth.existingSecret=auth',
      'piWorker.enabled=true', 'piWorker.token=fixture', 'mcp.enabled=true',
    ].join(',')], {encoding:'utf8'});
  const deployments = out.split(/^---$/m).filter(obj => /^kind: Deployment$/m.test(obj));
  assert.equal(deployments.length, 9);
  let init = 0;
  for (const deployment of deployments) {
    const name = deployment.match(/^  name: (.+)$/m)[1];
    const launcher = name === 'orbit-launcher';
    const spec = deployment.split('    spec:\n').at(-1);
    // The launcher opts in on its separate ServiceAccount.
    if (launcher) {
      assert.ok(spec.includes('serviceAccountName: orbit-launcher'));
      assert.ok(out.split(/^---$/m).some(doc => doc.includes('kind: ServiceAccount') &&
        doc.includes('name: orbit-launcher') && doc.includes('automountServiceAccountToken: true')));
    } else assert.ok(spec.includes('automountServiceAccountToken: false'), name);
    assert.ok(spec.includes('type: RuntimeDefault'), name);
    const containers = spec.split(/^        - name: /m).slice(1).filter(part => /^          image: /m.test(part));
    assert.ok(containers.length, name);
    if (spec.includes('initContainers:')) init += containers.length - 1;
    for (const c of containers) {
      for (const field of ['runAsNonRoot: true', 'allowPrivilegeEscalation: false', 'drop:', 'ALL', 'limits:', 'requests:']) {
        assert.ok(c.includes(field), name + ' missing ' + field);
      }
      if (!['orbit-postgresql', 'orbit-nats'].includes(name)) assert.ok(c.includes('readOnlyRootFilesystem: true'), name);
    }
  }
  assert.equal(init, 2);
});

test('Pi only reads a mounted seed and does not preserve Secret ownership', () => {
  for (const secret of ['', 'seed']) {
    const out = execFileSync('helm', ['template', 'orbit', 'deploy/helm/orbit',
      '--show-only', 'templates/pi-worker.yaml', '--set', 'ingress.enabled=false,piWorker.enabled=true,piWorker.token=fixture,piWorker.auth.existingSecret=' + secret], {encoding:'utf8'});
    assert.equal(out.includes('/seed/pi-agent'), Boolean(secret));
    assert.ok(!out.includes('cp -a'));
    assert.ok(out.includes('umask 077'));
  }
});
