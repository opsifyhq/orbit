import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  BOM_PATH,
  addressesOutside,
  bomProblems,
  dockerfileInputs,
  hostsOutside,
  imageHost,
  imageName,
  imagesOutside,
  renderProblems,
  renderedImages,
  resolvePointer,
  urlHosts,
} from './offline-bom.mjs';

const bom = () => JSON.parse(readFileSync(new URL(`../${BOM_PATH}`, import.meta.url), 'utf8'));

const env = (name, value) => `            - name: ${name}\n              value: "${value}"\n`;
const dns = (open) =>
  open
    ? `    - ports:\n        - protocol: UDP\n          port: 53\n`
    : `    - to:\n        - podSelector:\n            matchLabels:\n              k8s-app: kube-dns\n      ports:\n        - protocol: UDP\n          port: 53\n`;
const egress = (name, openDns = false) => `---\nkind: NetworkPolicy\nmetadata:\n  name: ${name}\nspec:\n  egress:\n${dns(openDns)}`;
const manifests = ({
  images,
  extra = '',
  tag = '1.2.3',
  cidr = '192.0.2.10/32',
  policy = 'orbit-launched-workers',
  mode = 'allowlist',
  openDns = false,
  egressPolicies = ['orbit-launcher-egress', 'orbit-web-egress'],
}) =>
  `kind: Deployment\nmetadata:\n  name: orbit-api\nspec:\n${images.map((image) => `          image: "${image}"\n`).join('')}` +
  env('ORBIT_IMAGE_PREFIX', 'registry.site.example/orbit') +
  env('ORBIT_LAUNCHER_TOOLS_IMAGE', 'registry.site.example/orbit/orbit-worker-tools:1.2.3') +
  env('ORBIT_IMAGE_TAG', tag) +
  env('ORBIT_LAUNCHER_IMAGE_PULL_SECRET', 'orbit-registry') +
  env('ORBIT_CA_SECRET_NAME', 'orbit-ca') +
  env('NEXT_TELEMETRY_DISABLED', '1') +
  env('ORBIT_API_URL', 'http://orbit-api:8080') +
  env('ORBIT_OUTBOUND_MODE', mode) +
  extra +
  `---\nkind: NetworkPolicy\nmetadata:\n  name: ${policy}\nspec:\n  podSelector:\n    matchLabels:\n      app.kubernetes.io/name: orbit-worker\n` +
  `    matchExpressions:\n      - key: orbit.launch-id\n        operator: Exists\n  egress:\n    - to:\n      - ipBlock:\n          cidr: ${cidr}\n` +
  `    - to:\n      - ipBlock:\n          cidr: 192.0.2.20/32\n` +
  dns(openDns) +
  egressPolicies.map((name) => egress(name)).join('');
const profileImages = ['api', 'web', 'launcher']
  .map((name) => `registry.site.example/orbit/orbit-${name}:1.2.3`)
  .concat(['registry.site.example/mirror/postgres:17-alpine', 'registry.site.example/mirror/nats:2.11-alpine']);

test('the committed inventory is well formed', () => {
  assert.deepEqual(bomProblems(bom()), []);
});

test('image references are split into registry and name', () => {
  assert.equal(imageHost('postgres:17-alpine'), '');
  assert.equal(imageHost('library/postgres:17'), '');
  assert.equal(imageHost('registry.site.example/mirror/postgres:17'), 'registry.site.example');
  assert.equal(imageHost('localhost:5000/a'), 'localhost:5000');
  assert.equal(imageName('registry.site.example/mirror/postgres:17@sha256:abc'), 'postgres');
  assert.deepEqual(imagesOutside(['postgres:17', 'registry.site.example/a:1', 'ghcr.io/x/y:1'], 'registry.site.example'), [
    'postgres:17',
    'ghcr.io/x/y:1',
  ]);
  assert.deepEqual(renderedImages('  - image: "a/b:1"\n    image: c:2\n  imagePullPolicy: x\n'), ['a/b:1', 'c:2']);
});

test('cluster services and placeholder hosts pass, public hosts do not', () => {
  const hosts = urlHosts('http://orbit-api:8080 nats://orbit-nats:4222 https://idp.site.example/keys https://api.github.com/x');
  assert.deepEqual(hostsOutside(hosts, 'site.example'), ['api.github.com']);
  assert.deepEqual(hostsOutside(['evilsite.example', 'x.svc'], 'site.example'), ['evilsite.example']);
  assert.deepEqual(addressesOutside('192.0.2.10/32 10.1.2.3 127.0.0.1', '192.0.2.0/24'), ['10.1.2.3']);
});

test('a clean render has no problems', () => {
  assert.deepEqual(renderProblems(manifests({ images: profileImages }), bom(), '1.2.3'), []);
});

test('a render that would reach outside is refused', () => {
  const problems = (overrides) => renderProblems(manifests({ images: profileImages, ...overrides }), bom(), '1.2.3');
  assert.match(
    problems({ images: [...profileImages.slice(0, 4), 'nats:2.11-alpine'] }).join('\n'),
    /image nats:2.11-alpine is not pulled from registry.site.example/,
  );
  assert.match(problems({ images: profileImages.slice(0, 4) }).join('\n'), /the inventory lists/);
  assert.match(problems({ extra: env('X', 'https://api.github.com') }).join('\n'), /URL host api.github.com/);
  assert.match(problems({ cidr: '0.0.0.0/0' }).join('\n'), /allows every address/);
  assert.match(problems({ cidr: '10.20.0.15/32' }).join('\n'), /NetworkPolicy destination 10.20.0.15\/32/);
  assert.match(problems({ tag: 'latest' }).join('\n'), /ORBIT_IMAGE_TAG is latest/);
  assert.match(problems({ policy: 'orbit-workers' }).join('\n'), /no NetworkPolicy for launched workers/);
  assert.match(problems({ cidr: '192.0.2.99/32' }).join('\n'), /launched workers cannot reach gitlab/);
  // #707
  assert.match(problems({ mode: 'open' }).join('\n'), /orbit-api does not run with ORBIT_OUTBOUND_MODE=allowlist/);
  assert.match(problems({ openDns: true }).join('\n'), /NetworkPolicy orbit-launched-workers lets DNS go to any address/);
  assert.match(problems({ egressPolicies: ['orbit-web-egress'] }).join('\n'), /no NetworkPolicy orbit-launcher-egress is rendered/);
});

test('inventory rows need a known class, an owner and a defined test', () => {
  const broken = bom();
  broken.dependencies[0].class = 'fine';
  broken.dependencies[1].owner = '#1';
  broken.dependencies[2].tests = ['T99'];
  broken.dependencies[3].evidence = 'observed';
  const problems = bomProblems(broken).join('\n');
  assert.match(problems, /unknown class fine/);
  assert.match(problems, /owner #1 is not one of/);
  assert.match(problems, /test T99 is not defined/);
  assert.match(problems, /observed without a record/);
});

test('a Dockerfile is read for what it takes from the network', () => {
  const inputs = dockerfileInputs(
    [
      'ARG WORKER_BASE=orbit-worker:latest',
      'FROM node:26@sha256:abc AS node',
      'FROM ${WORKER_BASE}',
      'ARG GH_VERSION=1.0.0',
      'RUN curl -fsSL "https://github.com/cli/cli/releases/x" && npm install -g @scope/tool@1.0.0',
      'COPY --from=node /usr/local/bin/node /usr/local/bin/node',
      'HEALTHCHECK CMD curl -fsS http://127.0.0.1:8080/healthz',
    ].join('\n'),
  );
  assert.deepEqual(inputs.bases, ['node:26@sha256:abc']);
  assert.deepEqual(inputs.hosts, ['github.com']);
  assert.deepEqual(inputs.globalPackages, ['@scope/tool']);
  assert.deepEqual(inputs.versionArgs, ['GH']);
});

test('version pointers read JSON, Dockerfile arguments and chart values', () => {
  const files = {
    'v.json': '{"a":{"b":"1.2.3"}}',
    'x.Dockerfile': 'ARG FOO_VERSION=4.5.6\n',
    'Chart.yaml': 'name: orbit\nappVersion: "0.1.0"\n',
    'values.yaml': '# c\napi:\n  image: orbit-api\n\npostgresql:\n  enabled: true\n  # note\n  image: postgres:17-alpine\nnats:\n  image: nats:2\n',
  };
  const readFile = (file) => files[file];
  assert.equal(resolvePointer('v.json#a.b', readFile), '1.2.3');
  assert.equal(resolvePointer('x.Dockerfile#ARG FOO_VERSION', readFile), '4.5.6');
  assert.equal(resolvePointer('Chart.yaml#appVersion', readFile), '0.1.0');
  assert.equal(resolvePointer('values.yaml#postgresql.image', readFile), 'postgres:17-alpine');
  assert.equal(resolvePointer('values.yaml#nats.image', readFile), 'nats:2');
  assert.equal(resolvePointer('v.json#a.missing', readFile), undefined);
});
