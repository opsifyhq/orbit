import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { siteValues, renderedProblems } from '../offline-bundle.mjs';

test('packaged fixed-worker profile checks imported pins without launcher permissions', t => {
  const dir = mkdtempSync(join(tmpdir(), 'orbit-pins-'));
  t.after(() => rmSync(dir, {recursive:true, force:true}));
  const chart = 'deploy/helm/orbit';
  execFileSync('helm', ['package', chart, '-d', dir]);
  const archive = join(dir, readdirSync(dir)[0]);
  const registry = 'mirror.example.org:5443/team/orbit';
  const names = ['orbit-api','orbit-web','orbit-worker-pi','nats','postgres'];
  const bundle = {images:names.map((name,i) => ({name,tag:'1.2.3',digest:'sha256:'+String(i).repeat(64)}))};
  const input = siteValues(bundle, registry);
  const render = flags => spawnSync('helm', ['template','orbit',archive,'--kube-version','1.30.0',
    '-f',chart+'/values-offline.example.yaml','-f','-', '--set',
    'launcher.enabled=false,launcher.admissionPolicy.enabled=false,piWorker.enabled=true,postgresql.password=test',
    ...flags], {input,encoding:'utf8'});
  const ok = render([]);
  assert.equal(ok.status,0,ok.stderr);
  assert.deepEqual(renderedProblems(ok.stdout,bundle,registry,true),[]);
  assert.ok(renderedProblems(ok.stdout,bundle,registry).length > 0);
  assert.ok(renderedProblems(ok.stdout+'\n---\nkind: ClusterRole\n',bundle,registry,true).length > 0);
  assert.ok(renderedProblems(ok.stdout.replace('sha256:'+'1'.repeat(64),'sha256:'+'9'.repeat(64)),bundle,registry,true).length > 0);
  assert.equal(ok.stdout.match(/image: .*orbit-worker-pi:.*@sha256:/g)?.length,2);
  assert.ok(ok.stdout.includes('imagePullSecrets:'));
  for (const setting of ['imageRegistry=mirror.example.org:5443/team/orbit-other',
      'nats.image=outside.example.org/nats:1@sha256:'+'3'.repeat(64),
      'platform.seedWorkerProfile=true','worker.enabled=true']) {
    assert.equal(render(['--set', setting]).status, 1, setting);
  }
  assert.equal(siteValues(bundle,registry), input);
});
