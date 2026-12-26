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

/// The rendered rule with this message, as a function of a request. A reading of the few CEL
/// forms these rules use, not a CEL evaluator: only an API server enforces the policy.
function rule(rendered, message) {
  const policy = rendered.split(/^---$/m).find(doc=>/^kind: ValidatingAdmissionPolicy$/m.test(doc) && doc.includes(message));
  assert.ok(policy, 'no rule says: '+message);
  const lines = policy.slice(0, policy.indexOf('message: "'+message)).split('- expression: ').at(-1);
  const js = cel=>cel.replace(/^>-/,'').replace(/^\s*"([^]*)"\s*$/,'$1').replaceAll('.all(v, ','.every(v => ')
    .replace(/has\(([\w.]+)\)/g,(_,path)=>'('+path.replaceAll('.','?.')+' !== undefined)');
  const variable = name=>js(policy.match(new RegExp('- name: '+name+'\\n\\s+expression: ([^]*?)(?=\\n    - name: |\\n  validations:)'))[1]);
  return (resource, object)=>{
    const run = (text, variables)=>Function('request','object','variables','return ('+text+')')({resource:{resource}},object,variables);
    const spec = run(variable('spec'));
    return run(js(lines),{spec,volumes:run(variable('volumes'),{spec}),labels:run(variable('labels'))});
  };
}

test('the launcher policy admits only the volumes and labels the launcher uses',()=>{
  const r=spawnSync('helm',['template','orbit','deploy/helm/orbit','--namespace','tenant','--kube-version','1.32.0','--set',
    'ingress.enabled=false,monitoring.token.existingSecret=metrics-token,ingress.tls.secretName=site-tls,'+
    'imagePullSecrets[0].name=site-registry,launcher.imagePullSecret=worker-registry'],{encoding:'utf8'});
  assert.equal(r.status,0,r.stderr);
  const own={'app.kubernetes.io/name':'orbit-worker','orbit.launch-id':'x'};
  const objects=(labels,volumes)=>[['pods',{metadata:{labels},spec:{volumes}}],
    ['jobs',{metadata:{labels:own},spec:{template:{metadata:labels&&{labels},spec:{volumes}}}}]];

  const volume=rule(r.stdout,'worker pods may only use emptyDir and Secret volumes');
  const good=[undefined,[],[{name:'tmp',emptyDir:{}},{name:'auth',secret:{secretName:'orbit-pi-auth'}}]];
  const bad=['hostPath','persistentVolumeClaim','csi','projected','configMap','nfs','ephemeral']
    .map(kind=>[{name:'tmp',emptyDir:{}},{name:'x',[kind]:{}}]);
  for (const v of good) for (const [kind,object] of objects(own,v)) assert.equal(volume(kind,object),true,JSON.stringify(v));
  for (const v of bad) for (const [kind,object] of objects(own,v)) assert.equal(volume(kind,object),false,JSON.stringify(v));

  const label=rule(r.stdout,'worker pods must have the labels of a launched worker and no other ORBIT component');
  // Kubernetes adds its own labels to a Job's template before the policy sees it.
  for (const l of [own,{...own,'batch.kubernetes.io/job-name':'x'}])
    for (const [kind,object] of objects(l)) assert.equal(label(kind,object),true,JSON.stringify(l));
  for (const l of [undefined,{},{'app.kubernetes.io/name':'orbit-worker'},{...own,'app.kubernetes.io/name':'orbit'},
    {...own,'app.kubernetes.io/instance':'orbit'},{...own,'app.kubernetes.io/component':'api'}])
    for (const [kind,object] of objects(l)) assert.equal(label(kind,object),false,JSON.stringify(l));

  const denied=JSON.parse(JSON.parse(r.stdout.match(/- name: denied\n\s+expression: (".*")/)[1]));
  assert.ok(denied.includes('metrics-token') && denied.includes('site-tls'),denied.join());
  assert.ok(denied.includes('site-registry') && denied.includes('worker-registry'),denied.join());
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
 labels=o['spec']['template']['metadata']['labels']
 image=s['containers'][0]['image']
 if o['metadata']['name']=='unrelated':msg='the launcher may only manage orbit-worker-<launch> workloads'
 elif '@' not in image:msg='worker images must be pinned by digest'
 elif image.startswith('unapproved'):msg='worker images must come from images.allowedPrefixes'
 elif s['automountServiceAccountToken']:msg='worker pods run as the default ServiceAccount without a mounted token'
 elif any('emptyDir' not in v and 'secret' not in v for v in s['volumes']):msg='worker pods may only use emptyDir and Secret volumes'
 elif labels['app.kubernetes.io/name']!='orbit-worker' or 'orbit.launch-id' not in labels:msg='worker pods must have the labels of a launched worker and no other ORBIT component'
if msg:
 if mode.startswith('missing-') and mode[8:] in msg:sys.exit(0)
 sys.exit('denied request: '+(msg if mode!='other' else 'unrelated refusal'))
`,{mode:0o700});
  for(const mode of ['ok','absent','missing-digest','missing-volumes','missing-labels','other','unavailable']){
    const r=spawnSync('/bin/sh',['deploy/helm/orbit/files/check-admission.sh'],{
      env:{...process.env,PATH:dir+':'+process.env.PATH,MODE:mode,NAMESPACE:'tenant',PROBE_IMAGE:prefix+'/launcher@'+pin},encoding:'utf8'});
    assert.equal(r.status,mode==='ok'?0:1,mode+r.stderr);
    assert.doesNotMatch(r.stderr,/unrelated refusal|connection refused/);
  }
});
