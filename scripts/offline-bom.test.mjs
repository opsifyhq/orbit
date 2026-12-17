import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  BOM_PATH,
  SUMMARY_EXAMPLE_PATH,
  addressesOutside,
  bomProblems,
  dockerfileInputs,
  hostsOutside,
  imageHost,
  imageName,
  imagesOutside,
  isInternalAddress,
  renderProblems,
  renderedImages,
  resolvePointer,
  summaryProblems,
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

// ---------------------------------------------------------------- evidence summary (#705)

const example = () => JSON.parse(readFileSync(new URL(`../${SUMMARY_EXAMPLE_PATH}`, import.meta.url), 'utf8'));
const changed = (change) => {
  const summary = example();
  change(summary);
  return summaryProblems(summary, bom());
};

test('the export boundary is adopted, and approving an export stays with the site', () => {
  const boundary = bom().exportBoundary;
  assert.equal(boundary.decision, 'adopted');
  assert.match(boundary.approval, /approves no export/);
  assert.match(boundary.approval, /owner of the site approves each summary/);
  for (const kept of ['Raw logs', 'prompts', 'Source code', 'tokens', 'Host names', 'Incident records']) {
    assert.ok(boundary.staysInside.some((line) => line.includes(kept)), kept);
  }
  const proposal = bom();
  proposal.exportBoundary = { ...proposal.exportBoundary, decidedOn: undefined };
  assert.deepEqual(bomProblems(proposal), ['exportBoundary: an adopted boundary names when and by whom, and who approves an export']);
});

test('the example summary passes, and it is marked as made up', () => {
  assert.deepEqual(summaryProblems(example(), bom()), []);
  assert.equal(example().synthetic, true);
});

test('a summary nobody at the site approved does not leave', () => {
  const refusal = ['review: not approved by the owner of the site, so it does not leave'];
  assert.deepEqual(changed((s) => delete s.review), refusal);
  assert.deepEqual(changed((s) => (s.review.approved = false)), refusal);
  assert.deepEqual(changed((s) => (s.review.approved = 'yes')), refusal);
  // The role is recorded; the person's name stays inside.
  assert.deepEqual(changed((s) => (s.review.by = 'A. Person')), ['review.by: "site owner"; the name of the person stays inside']);
});

test('a field outside the format is refused wherever it is', () => {
  assert.deepEqual(changed((s) => (s.log = 'line 1')), ['summary: field "log" is not part of a summary']);
  assert.deepEqual(changed((s) => (s.platform.nodes = 12)), ['platform: field "nodes" is not part of a summary']);
  assert.deepEqual(changed((s) => (s.components[0].namespace = 'orbit')), ['components[0]: field "namespace" is not part of a summary']);
  assert.deepEqual(changed((s) => (s.failure.transcript = 'x')), ['failure: field "transcript" is not part of a summary']);
  assert.deepEqual(changed((s) => (s.components[1].name = 'site-proxy')), ['components[1].name: not an image or component of the inventory']);
  assert.deepEqual(changed((s) => (s.platform.kubernetes = '1.30.4-site7')), ['platform.kubernetes: the minor version, such as 1.30']);
  assert.deepEqual(changed((s) => (s.date = '2026-12-13T09:14:02Z')), ['date: a day as YYYY-MM-DD, without a time']);
  assert.deepEqual(changed((s) => (s.dns.other = '1')), ['dns.other: a count is a whole number']);
});

test('only public names and addresses are listed as destinations', () => {
  const at = (value) => changed((s) => (s.publicDestinations = ['registry.npmjs.org', value]));
  for (const internal of ['10.1.2.3', '172.20.0.9', '192.168.2.10', '100.64.3.1', '169.254.169.254', '127.0.0.1', 'fd00::12', 'fe80::1', '203.0.113.0/24']) {
    assert.deepEqual(at(internal), ['publicDestinations[1]: not a public address'], internal);
  }
  for (const internal of ['gitlab.corp', 'registry.site.internal', 'orbit-api.orbit.svc', 'nas.local', 'git.site.example']) {
    assert.deepEqual(at(internal), ['publicDestinations[1]: not a public name'], internal);
  }
  for (const shaped of ['gitlab', 'registry.npmjs.org:443', 'registry.npmjs.org/pi']) {
    assert.deepEqual(at(shaped), ['publicDestinations[1]: a full public name, without a port or a path'], shaped);
  }
  assert.deepEqual(at('203.0.113.7'), []);
  assert.deepEqual(at('2001:db8::7'), []);
  assert.equal(isInternalAddress('172.32.0.1'), false);
  assert.equal(isInternalAddress('172.31.255.255'), true);
});

test('the failure text names placeholders, not the site', () => {
  const message = (text) => changed((s) => (s.failure.message = text));
  assert.deepEqual(message('The Job on 10.40.3.17 could not pull.'), ['failure.message: holds an address outside the placeholder range 192.0.2.0/24']);
  assert.deepEqual(message('The Job could not reach gitlab.customer.nl.'), ['failure.message: holds a name that is neither under site.example nor in publicDestinations']);
  assert.deepEqual(message('Ask j.jansen@customer.nl.'), [
    'failure.message: holds an e-mail address',
    'failure.message: holds a name that is neither under site.example nor in publicDestinations',
  ]);
  assert.deepEqual(message('GET https://git.site.example/api/v4/projects failed.'), ['failure.message: holds an address with a scheme; name the placeholder instead']);
  assert.deepEqual(message('The pod at fd12:3456::9 was refused.'), ['failure.message: holds an IPv6 address']);
  assert.deepEqual(message('first line\nsecond line'), ['failure.message: one line of at most 600 characters']);
  assert.deepEqual(message('word '.repeat(121)), ['failure.message: one line of at most 600 characters']);
  // The placeholders of the inventory and a destination that is listed are fine.
  assert.deepEqual(message('registry.site.example at 192.0.2.10 refused; registry.npmjs.org was asked for.'), []);
  assert.deepEqual(changed((s) => delete s.failure), ['failure: a failed test names the step that failed']);
  assert.deepEqual(
    changed((s) => {
      delete s.failure;
      s.result = 'passed';
    }),
    [],
  );
});

test('keys, tokens and certificates are refused without being repeated', () => {
  const secrets = {
    'a token': 'glpat-' + 'x'.repeat(20),
    'a signed token': ['eyJhbGciOiJIUzI1NiJ9', 'eyJzdWIiOiIxMjM0NTY3ODkwIn0', 'c2lnbmF0dXJl'].join('.'),
    'a certificate or key': '-----BEGIN CERTIFICATE-----',
    'an authorization header': 'Authorization: Bearer abcdef123456',
    'a long opaque value': 'Zm9v'.repeat(12),
  };
  for (const [what, secret] of Object.entries(secrets)) {
    const problems = changed((s) => (s.failure.message = `The request with ${secret} failed.`));
    assert.ok(problems.includes(`summary: holds what looks like ${what}`), `${what}: ${problems.join('; ')}`);
    assert.ok(!problems.join(' ').includes(secret), `${what} is repeated in the answer`);
  }
  // A digest is the one long value a summary carries.
  assert.deepEqual(summaryProblems(example(), bom()), []);
});

test('the site\'s own values are searched for everywhere and never repeated', () => {
  const summary = example();
  summary.failure.step = 'T5 on the Zeeland cluster';
  summary.platform.storage.product = 'Longhorn zeeland';
  const problems = summaryProblems(summary, bom(), ['customer.nl', 'ZEELAND', '  ', 'ab']);
  assert.deepEqual(problems, ['summary: holds site value 2 of the list given']);
  assert.deepEqual(summaryProblems(example(), bom(), ['customer.nl', 'zeeland']), []);
});
