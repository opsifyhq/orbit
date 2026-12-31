import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test, { after } from 'node:test';
import { fileURLToPath } from 'node:url';

import { BOM_PATH } from './offline-bom.mjs';
import {
  MANIFEST,
  SUMS,
  imageDigest,
  imageTag,
  manifestProblems,
  mutableTag,
  platformManifest,
  renderedProblems,
  requiredImages,
  sha256File,
  siteValues,
  sumProblems,
  verifyBundle,
} from './offline-bundle.mjs';

const bom = () => JSON.parse(readFileSync(new URL(`../${BOM_PATH}`, import.meta.url), 'utf8'));
const sha = (data) => `sha256:${createHash('sha256').update(data).digest('hex')}`;
const PLATFORM = 'linux/amd64';
const script = fileURLToPath(new URL('./offline-bundle.mjs', import.meta.url));
const scratch = mkdtempSync(path.join(tmpdir(), 'orbit-offline-test-'));
after(() => rmSync(scratch, { recursive: true, force: true }));

/** An OCI layout archive as `docker save --platform` writes it, with one attestation. */
function ociArchive(dir, name, { platform = PLATFORM, layer = `layer of ${name}` } = {}) {
  const [os, architecture] = platform.split('/');
  const layout = path.join(dir, `${name}-layout`);
  mkdirSync(path.join(layout, 'blobs/sha256'), { recursive: true });
  const blob = (data) => {
    const digest = sha(data);
    writeFileSync(path.join(layout, 'blobs/sha256', digest.slice(7)), data);
    return { digest, size: Buffer.byteLength(data) };
  };
  const config = blob(JSON.stringify({ os, architecture, rootfs: { type: 'layers' } }));
  const layerBlob = blob(layer);
  const manifest = blob(
    JSON.stringify({
      schemaVersion: 2,
      mediaType: 'application/vnd.oci.image.manifest.v1+json',
      config: { mediaType: 'application/vnd.oci.image.config.v1+json', ...config },
      layers: [{ mediaType: 'application/vnd.oci.image.layer.v1.tar', ...layerBlob }],
    }),
  );
  const attestation = blob(JSON.stringify({ schemaVersion: 2, layers: [] }));
  writeFileSync(path.join(layout, 'oci-layout'), '{"imageLayoutVersion":"1.0.0"}');
  writeFileSync(
    path.join(layout, 'index.json'),
    JSON.stringify({
      schemaVersion: 2,
      manifests: [
        { mediaType: 'application/vnd.oci.image.manifest.v1+json', ...manifest, platform: { os, architecture } },
        { mediaType: 'application/vnd.oci.image.manifest.v1+json', ...attestation, annotations: { 'io.containerd.manifest.subject': manifest.digest } },
      ],
    }),
  );
  return { layout, digest: manifest.digest, layerDigest: layerBlob.digest };
}

/** A complete bundle of fixture images. Returns its directory and manifest. */
async function fixtureBundle({ platform = PLATFORM, skip = [], tag = '1.2.3' } = {}) {
  const dir = mkdtempSync(path.join(scratch, 'orbit-bundle-'));
  const work = mkdtempSync(path.join(scratch, 'orbit-bundle-work-'));
  mkdirSync(path.join(dir, 'images'));
  mkdirSync(path.join(dir, 'chart'));
  writeFileSync(path.join(dir, 'chart/orbit-1.2.3.tgz'), 'chart');
  const images = [];
  for (const name of requiredImages(bom()).filter((name) => !skip.includes(name))) {
    const { layout, digest } = ociArchive(work, name, { platform });
    const archive = `images/${name}.tar`;
    execFileSync('tar', ['-cf', path.join(dir, archive), '-C', layout, '.']);
    images.push({ name, source: `source.example/${name}:${tag}`, tag, digest, platform, archive });
  }
  const manifest = { schemaVersion: 1, version: '1.2.3', platform, images, chart: { archive: 'chart/orbit-1.2.3.tgz' } };
  writeFileSync(path.join(dir, MANIFEST), JSON.stringify(manifest));
  await sums(dir);
  rmSync(work, { recursive: true, force: true });
  return { dir, manifest };
}

async function sums(dir) {
  const files = execFileSync('find', ['.', '-type', 'f', '!', '-name', SUMS], { cwd: dir, encoding: 'utf8' })
    .split('\n')
    .filter(Boolean)
    .map((file) => file.slice(2))
    .sort();
  const lines = [];
  for (const file of files) lines.push(`${(await sha256File(path.join(dir, file)))}  ${file}`);
  writeFileSync(path.join(dir, SUMS), `${lines.join('\n')}\n`);
}

const verify = (dir, extra = {}) => verifyBundle(dir, { values: [], platform: PLATFORM, ...extra });

test('a complete bundle verifies', async () => {
  const { dir } = await fixtureBundle();
  assert.deepEqual(await verify(dir), []);
});

test('a bundle rewritten consistently passes on its own and fails against the expected checksum list', async () => {
  const { dir } = await fixtureBundle();
  const expect = await sha256File(path.join(dir, SUMS));
  assert.deepEqual(await verify(dir, { expect }), []);
  writeFileSync(path.join(dir, 'provenance.json'), '{}');
  await sums(dir);
  assert.deepEqual(await verify(dir), []);
  const problems = await verify(dir, { expect });
  assert.equal(problems.length, 1);
  assert.match(problems[0], /this is not the bundle that was exported/);
});

test('a dry run of an import writes no file', async () => {
  const { dir, manifest } = await fixtureBundle();
  const cwd = mkdtempSync(path.join(scratch, 'orbit-bundle-cwd-'));
  const out = path.join(cwd, 'site.yaml');
  writeFileSync(out, 'edited on site');
  const expect = await sha256File(path.join(dir, SUMS));
  writeFileSync(path.join(scratch, 'docker'), '#!/bin/sh\nexit 27\n', { mode: 0o700 });
  const printed = execFileSync(process.execPath, [script, 'import', dir, '--registry', 'registry.site.example/orbit',
    '--values-out', out, `--expect=${expect}`, '--dry-run'], { cwd, encoding: 'utf8', env: { PATH: scratch + path.delimiter + process.env.PATH } });
  assert.equal(readFileSync(out, 'utf8'), 'edited on site');
  assert.deepEqual(readdirSync(cwd), ['site.yaml']);
  assert.ok(printed.includes(siteValues(manifest, 'registry.site.example/orbit')), printed);
  assert.doesNotMatch(printed, /Wrote/);
});

test('ambiguous import arguments fail before the bundle is read', () => {
  for (const args of [
    ['--values-out', '--dry-run'], ['--expect', '--dry-run'], ['--unknown', '--dry-run'],
    ['--expect=', '--dry-run'], ['--expect=bad', '--dry-run'], ['--dry-run=true'],
    ['--values-out=--dry-run'], ['--platform=--expect'],
    ['--registry=second.example'], ['--values', 'a.yaml'], ['extra-directory'],
  ]) {
    const result = spawnSync(process.execPath, [script, 'import', 'missing', '--registry', 'registry.example', ...args],
      { cwd: scratch, encoding: 'utf8' });
    assert.equal(result.status, 1, args.join(' '));
    assert.match(result.stderr, /offline-bundle:/);
    assert.doesNotMatch(result.stderr, /SHA256SUMS|ENOENT/);
  }
});

test('invalid render prerequisites fail before verification reads the bundle', async () => {
  const missing = path.join(scratch, 'missing');
  assert.match((await verify(missing, { namespaceOnly: true }))[0], /requires --values/);
  assert.match((await verify(missing, { values: ['site.yaml'] }))[0], /needs --registry/);
});

test('both checksum spellings enforce the external checksum during an import preview', async () => {
  const { dir } = await fixtureBundle();
  const wrong = '0'.repeat(64);
  for (const args of [['--expect', wrong], [`--expect=${wrong}`]]) {
    const result = spawnSync(process.execPath,
      [script, 'import', dir, '--registry=registry.example', ...args, '--dry-run'],
      { cwd: scratch, encoding: 'utf8', env: { PATH: scratch } });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /this is not the bundle that was exported/);
    assert.equal(result.stdout, '');
  }
});

test('a changed, missing or added file is refused', async () => {
  const { dir } = await fixtureBundle();
  appendFileSync(path.join(dir, 'images/nats.tar'), 'x');
  rmSync(path.join(dir, 'chart/orbit-1.2.3.tgz'));
  writeFileSync(path.join(dir, 'extra.txt'), 'x');
  const problems = await verify(dir);
  assert.ok(problems.includes('images/nats.tar does not match its checksum'), problems.join('\n'));
  assert.ok(problems.includes('chart/orbit-1.2.3.tgz is missing'), problems.join('\n'));
  assert.ok(problems.includes(`extra.txt is not listed in ${SUMS}`), problems.join('\n'));
});

test('an archive whose content is not the recorded image is refused even with fresh checksums', async () => {
  const { dir, manifest } = await fixtureBundle();
  // Replace the NATS archive with another image and recompute the checksums: only the
  // digest chain can tell.
  const work = mkdtempSync(path.join(scratch, 'orbit-bundle-swap-'));
  const other = ociArchive(work, 'nats', { layer: 'something else' });
  execFileSync('tar', ['-cf', path.join(dir, 'images/nats.tar'), '-C', other.layout, '.']);
  await sums(dir);
  const recorded = manifest.images.find((image) => image.name === 'nats').digest;
  assert.deepEqual(await verify(dir), [`nats: the archive holds ${other.digest}, the manifest records ${recorded}`]);
});

test('a layer that does not match its digest is refused', async () => {
  const { dir } = await fixtureBundle();
  const work = mkdtempSync(path.join(scratch, 'orbit-bundle-layer-'));
  execFileSync('tar', ['-xf', path.join(dir, 'images/postgres.tar'), '-C', work]);
  const manifest = JSON.parse(readFileSync(path.join(work, 'index.json'), 'utf8')).manifests[0];
  const layer = JSON.parse(readFileSync(path.join(work, 'blobs/sha256', manifest.digest.slice(7)), 'utf8')).layers[0];
  writeFileSync(path.join(work, 'blobs/sha256', layer.digest.slice(7)), 'tampered');
  execFileSync('tar', ['-cf', path.join(dir, 'images/postgres.tar'), '-C', work, '.']);
  await sums(dir);
  assert.deepEqual(await verify(dir), [`postgres: blob ${layer.digest} does not match its digest`]);
});

test('an incomplete bundle, another platform or a moving tag is refused', async () => {
  const incomplete = await fixtureBundle({ skip: ['orbit-worker-tools'] });
  assert.deepEqual(await verify(incomplete.dir), ['image orbit-worker-tools is missing from the bundle']);

  const arm = await fixtureBundle({ platform: 'linux/arm64' });
  const problems = await verify(arm.dir);
  assert.ok(problems.includes('the bundle is for linux/arm64, the site needs linux/amd64'), problems.join('\n'));
  assert.ok(problems.includes('image nats is linux/arm64, the site needs linux/amd64'), problems.join('\n'));

  const latest = await fixtureBundle({ tag: 'latest' });
  assert.ok((await verify(latest.dir)).includes('image orbit-api uses the moving tag latest'));
});

test('the manifest is checked before any file is read', () => {
  const manifest = {
    schemaVersion: 1,
    platform: PLATFORM,
    chart: { archive: 'chart/x.tgz' },
    images: requiredImages(bom()).map((name) => ({ name, tag: '1', digest: `sha256:${'a'.repeat(64)}`, platform: PLATFORM })),
  };
  assert.deepEqual(manifestProblems(manifest, bom(), PLATFORM), []);
  manifest.images.push({ ...manifest.images[0] });
  manifest.images[1].digest = 'sha256:short';
  manifest.images[2].tag = '';
  assert.deepEqual(manifestProblems(manifest, bom(), PLATFORM), [
    `image ${manifest.images[0].name} is in the bundle twice`,
    `image ${manifest.images[1].name} has no valid digest`,
    `image ${manifest.images[2].name} has no tag`,
  ]);
});

test('the platform image of a saved archive is the one entry that is not an attestation', () => {
  const index = {
    manifests: [
      { digest: 'sha256:a', platform: { os: 'linux', architecture: 'amd64' } },
      { digest: 'sha256:b', annotations: { 'io.containerd.manifest.subject': 'sha256:a' } },
    ],
  };
  assert.equal(platformManifest(index, PLATFORM).digest, 'sha256:a');
  assert.equal(platformManifest(index, 'linux/arm64'), null);
  index.manifests.push({ digest: 'sha256:c', platform: { os: 'linux', architecture: 'amd64' } });
  assert.equal(platformManifest(index, PLATFORM), null);
});

test('checksums name every file once', () => {
  const expected = new Map([['a', '1'], ['b', '2']]);
  assert.deepEqual(sumProblems(expected, new Map([['a', '1'], ['b', '2']])), []);
  assert.deepEqual(sumProblems(expected, new Map([['a', '9'], ['c', '3']])), ['a does not match its checksum', 'b is missing', 'c is not listed in SHA256SUMS']);
});

test('references, tags and digests', () => {
  assert.equal(imageTag('registry.site.example:5000/orbit/orbit-api:1.2.3@sha256:abc'), '1.2.3');
  assert.equal(imageTag('registry.site.example:5000/orbit/orbit-api'), '');
  assert.equal(imageDigest('r.example/a:1@sha256:abc'), 'sha256:abc');
  assert.equal(imageDigest('r.example/a:1'), '');
  assert.equal(mutableTag('latest'), 'uses the moving tag latest');
  assert.equal(mutableTag(''), 'has no tag');
  assert.equal(mutableTag('0.41.1'), '');
});

test('a rendered profile may pull only the bundle, from the site registry, by digest', async () => {
  const { manifest } = await fixtureBundle();
  const registry = 'registry.site.example/orbit';
  const digest = (name) => manifest.images.find((image) => image.name === name).digest;
  const image = (name, ref = `${registry}/${name}:1.2.3@${digest(name)}`) => `          image: "${ref}"\n`;
  const rules = '    - name: imagePrefixes\n      message: "worker images must be pinned by digest (images.requireDigest)"\n';
  const tools = `            - name: ORBIT_LAUNCHER_TOOLS_IMAGE\n              value: "${registry}/orbit-worker-tools:1.2.3@${digest('orbit-worker-tools')}"\n`;
  const good = ['orbit-api', 'orbit-web', 'orbit-launcher', 'postgres', 'nats'].map((name) => image(name)).join('') + tools + rules;
  assert.deepEqual(renderedProblems(good, manifest, registry), []);

  const other = `sha256:${'c'.repeat(64)}`;
  const bad =
    image('orbit-api', `ghcr.io/opsifyhq/orbit/orbit-api:1.2.3@${digest('orbit-api')}`) +
    image('orbit-web', `${registry}/orbit-web:1.2.3`) +
    image('nats', `${registry}/nats:1.2.3@${other}`) +
    image('busybox', `${registry}/busybox:1@${other}`) +
    tools;
  assert.deepEqual(renderedProblems(bad, manifest, registry), [
    `ghcr.io/opsifyhq/orbit/orbit-api:1.2.3@${digest('orbit-api')} is not in the site registry ${registry}`,
    `${registry}/orbit-web:1.2.3 has no digest`,
    `${registry}/nats:1.2.3@${other} has digest ${other}; the bundle holds ${digest('nats')}`,
    `${registry}/busybox:1@${other} is not in the bundle`,
    'images.allowedPrefixes is not set: worker profiles could start images from anywhere',
    'images.requireDigest is not set: worker profiles could start images without a digest',
  ]);
});

test('the generated site values render a profile that pulls only the bundle', async () => {
  const { dir, manifest } = await fixtureBundle();
  const registry = 'registry.site.example/orbit';
  const values = path.join(dir, '..', `${path.basename(dir)}-site.yaml`);
  writeFileSync(values, siteValues(manifest, registry));
  const chart = fileURLToPath(new URL('../deploy/helm/orbit', import.meta.url));
  const profile = path.join(chart, 'values-offline.example.yaml');
  const rendered = execFileSync(
    'helm',
    ['template', 'orbit', chart, '-n', 'orbit', '--kube-version', '1.31.0', '-f', profile, '-f', values, '--set', 'postgresql.password=x', '--set', 'platform.seedWorkerProfile=false'],
    { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
  );
  assert.deepEqual(renderedProblems(rendered, manifest, registry), []);
  // Without the generated values the profile is refused.
  const plain = execFileSync('helm', ['template', 'orbit', chart, '-n', 'orbit', '--kube-version', '1.31.0', '-f', profile, '--set', 'postgresql.password=x'], {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
  });
  assert.ok(renderedProblems(plain, manifest, registry).length > 0);
});
