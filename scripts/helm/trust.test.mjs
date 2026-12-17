import { test } from 'node:test';
import { strict as assert } from 'node:assert';
import { spawnSync } from 'node:child_process';

test('CA projections select one public entry and reject ambiguous sources', () => {
  function render(setting) {
    return spawnSync('helm', ['template', 'orbit', 'deploy/helm/orbit','--kube-version','1.30.0',
      '--set','ingress.enabled=false,caCertificates.enabled=true,worker.enabled=true,worker.token=fixture,mcp.enabled=true',
      '--set',setting],{encoding:'utf8'});
  }
  for (const setting of ['caCertificates.secretName=', 'caCertificates.secretName=orbit-secrets',
    'caCertificates.secretName=orbit-tls','caCertificates.secretName=trust,caCertificates.key=../bad']) {
    const bad=render(setting);
    assert.equal(bad.status,1);
    assert.match(bad.stderr,/caCertificates/);
  }
  const ok=render('caCertificates.secretName=trust,caCertificates.key=roots.pem');
  assert.equal(ok.status,0,ok.stderr);
  assert.equal(ok.stdout.match(/path: "roots.pem"/g)?.length,4);
  assert.equal(ok.stdout.match(/subPath: "roots.pem"/g)?.length,4);
});
