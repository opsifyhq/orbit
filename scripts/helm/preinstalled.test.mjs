import {test} from 'node:test';
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtempSync, writeFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

const pin = 'sha256:' + 'a'.repeat(64);
const prefix = 'mirror.example.org/orbit';
const settings = [
  'ingress.enabled=false', 'platform.seedWorkerProfile=false',
  'launcher.enabled=true','launcher.admissionPolicy.enabled=false',
  'launcher.admissionPolicy.preinstalled=true', 'images.requireDigest=true',
  'imageRegistry='+prefix, 'images.allowedPrefixes[0]='+prefix+'/',
  'postgresql.image='+prefix+'/postgres@'+pin, 'nats.image='+prefix+'/nats@'+pin,
  ...['api','web','worker','piWorker','opencodeWorker','launcher','launcher.tools'].map(k=>k+'.digest='+pin),
];

test('preinstalled launcher uses the provisioned identity and requires independent safeguards',()=>{
  const render = (...extra)=>spawnSync('helm',['template','orbit','deploy/helm/orbit','--namespace','tenant',
    '--kube-version','1.32.0','--set',[...settings,...extra].join(',')],{encoding:'utf8'});
  const ok=render();
  assert.equal(ok.status,0,ok.stderr);
  assert.doesNotMatch(ok.stdout,/^kind: (?:Cluster|Role|Namespace|Validating)/m);
  assert.doesNotMatch(ok.stdout,/kind: ServiceAccount\nmetadata:\n  name: orbit-launcher/);
  assert.match(ok.stdout,/serviceAccountName: orbit-launcher/);
  assert.match(ok.stdout,/name: check-launcher-admission/);
  assert.match(ok.stdout,/create --dry-run=server/);
  for (const bad of ['namespaceOnly=true','launcher.enabled=false','launcher.admissionPolicy.enabled=true',
    'images.requireDigest=false','platform.seedWorkerProfile=true','launcher.admissionPolicy.preinstalled=false',
    'monitoring.serviceMonitor.enabled=true,monitoring.serviceMonitor.namespace=foreign']) {
    const r=render(bad);
    assert.equal(r.status,1,bad);
    assert.match(r.stderr,/admission|namespaceOnly|seedWorkerProfile/);
  }
});

test('probe fails closed on missing controls, unavailable API, or unrelated denial',t=>{
  const dir=mkdtempSync(join(tmpdir(),'orbit-probe-'));
  t.after(()=>rmSync(dir,{recursive:true,force:true}));
  writeFileSync(join(dir,'kubectl'),`#!/usr/bin/env python3
import sys,json,os
assert sys.argv[1:]==['-n','tenant','create','--dry-run=server','--validate=false','--request-timeout=10s','-f','-']
o=json.load(sys.stdin)
mode=os.environ['MODE']
if mode=='unavailable':sys.exit('connection refused')
if mode=='absent':sys.exit(0)
msg=''
if o['kind']=='Secret':
 if o['metadata']['name']=='unrelated': msg='the launcher may only manage its per-launch orbit-worker-<launch>-env Secrets'
else:
 s=o['spec']['template']['spec']
 image=s['containers'][0]['image']
 if o['metadata']['name']=='unrelated':msg='the launcher may only manage orbit-worker-<launch> workloads'
 elif '@' not in image:msg='worker images must be pinned by digest'
 elif image.startswith('unapproved'):msg='worker images must come from images.allowedPrefixes'
 elif s['automountServiceAccountToken']:msg='worker pods run as the default ServiceAccount without a mounted token'
if msg:
 if mode=='missing-digest' and 'digest' in msg:sys.exit(0)
 sys.exit('denied request: '+(msg if mode!='other' else 'unrelated refusal'))
`,{mode:0o700});
  for(const mode of ['ok','absent','missing-digest','other','unavailable']){
    const r=spawnSync('/bin/sh',['deploy/helm/orbit/files/check-admission.sh'],{
      env:{...process.env,PATH:dir+':'+process.env.PATH,MODE:mode,NAMESPACE:'tenant',PROBE_IMAGE:prefix+'/launcher@'+pin},encoding:'utf8'});
    assert.equal(r.status,mode==='ok'?0:1,mode+r.stderr);
    assert.doesNotMatch(r.stderr,/unrelated refusal|connection refused/);
  }
});
