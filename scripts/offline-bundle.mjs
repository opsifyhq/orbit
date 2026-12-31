// Offline distribution bundle (#706): everything a disconnected site needs to install the
// reference profile (docs/development/disconnected-kubernetes.md), checked before anything
// reaches the cluster.
//
//   node scripts/offline-bundle.mjs export --out DIR [--platform linux/amd64] [--tag VERSION]
//        [--source-registry REGISTRY] [--image NAME=REFERENCE ...] [--only NAME,...]
//        Connected side. Saves every image the profile runs from the local Docker image
//        store (it never pulls), packages the chart and writes the manifest, an SBOM,
//        provenance and SHA256SUMS.
//   node scripts/offline-bundle.mjs verify DIR [--platform linux/amd64] [--expect SHA256]
//        [--registry HOST/PATH --values FILE ... [--namespace-only] [--kube-version VERSION]]
//        Either side, no network. Fails on a missing, extra or changed file, an image
//        whose content does not match its recorded digest or platform, a mutable tag, a
//        missing image, and (with --values) a rendered workload that would pull an image
//        from anywhere but the site registry or without the bundle's digest. Everything
//        it compares is inside the bundle; --expect, the SHA-256 of SHA256SUMS that
//        export printed and that travelled separately, is what ties it to its origin.
//   node scripts/offline-bundle.mjs import DIR --registry HOST/PATH [--expect SHA256] [--platform linux/amd64]
//        [--values-out FILE] [--dry-run]
//        Disconnected side. Verifies, then loads, tags and pushes each image to the site
//        registry and fails when the registry stores it under another digest. Writes the
//        values that pin the chart to what was pushed. Running it again changes nothing.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, createReadStream, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

import { BOM_PATH, imageName, renderedImages, resolvePointer } from './offline-bom.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const CHART = 'deploy/helm/orbit';
export const MANIFEST = 'manifest.json';
export const SUMS = 'SHA256SUMS';
export const SCHEMA = 1;
const DIGEST = /^sha256:[a-f0-9]{64}$/;

// Chart values that pin each ORBIT image; the third-party images take a full reference.
export const CHART_KEYS = {
  'orbit-api': 'api',
  'orbit-web': 'web',
  'orbit-launcher': 'launcher',
  'orbit-worker-tools': 'launcher.tools',
  'orbit-worker': 'worker',
  'orbit-worker-pi': 'piWorker',
  'orbit-worker-opencode': 'opencodeWorker',
};
export const FULL_REFERENCE_KEYS = { postgres: 'postgresql.image', nats: 'nats.image' };

// ---------------------------------------------------------------- pure checks

/** Images the profile runs: what the chart renders and what the launcher starts. */
export function requiredImages(bom) {
  return bom.images.filter((image) => image.profile === 'chart' || image.profile === 'runtime').map((image) => image.name).sort();
}

/** Tag of a reference without registry or digest, or '' when it has none. */
export function imageTag(reference) {
  const last = reference.split('@')[0].split('/').pop();
  return last.includes(':') ? last.split(':').pop() : '';
}

/** Digest of a reference (`...@sha256:...`), or ''. */
export function imageDigest(reference) {
  const at = reference.indexOf('@');
  return at < 0 ? '' : reference.slice(at + 1);
}

/** Why a tag cannot identify a release, or '' when it can. */
export function mutableTag(tag) {
  if (!tag) return 'has no tag';
  if (tag === 'latest' || tag === 'dev' || tag === 'edge' || tag === 'main') return `uses the moving tag ${tag}`;
  return '';
}

/**
 * The manifest a platform-specific `docker save` describes: the one entry of the archive's
 * index.json that carries the platform (the others are attestations that name it as their
 * subject).
 */
export function platformManifest(index, platform) {
  const [os, architecture] = platform.split('/');
  const entries = (index.manifests ?? []).filter((entry) => !entry.annotations?.['io.containerd.manifest.subject']);
  const matching = entries.filter((entry) => !entry.platform || (entry.platform.os === os && entry.platform.architecture === architecture));
  if (entries.length !== 1 || matching.length !== 1) return null;
  return matching[0];
}

/** Problems in a bundle manifest, before any file is read. */
export function manifestProblems(manifest, bom, platform) {
  const problems = [];
  if (manifest.schemaVersion !== SCHEMA) problems.push(`${MANIFEST}: schemaVersion ${manifest.schemaVersion}, expected ${SCHEMA}`);
  if (manifest.platform !== platform) problems.push(`the bundle is for ${manifest.platform}, the site needs ${platform}`);
  const names = (manifest.images ?? []).map((image) => image.name);
  for (const name of requiredImages(bom)) if (!names.includes(name)) problems.push(`image ${name} is missing from the bundle`);
  for (const name of names.filter((name, index) => names.indexOf(name) !== index)) problems.push(`image ${name} is in the bundle twice`);
  for (const image of manifest.images ?? []) {
    if (!DIGEST.test(image.digest ?? '')) problems.push(`image ${image.name} has no valid digest`);
    const reason = mutableTag(image.tag);
    if (reason) problems.push(`image ${image.name} ${reason}`);
    if (image.platform !== platform) problems.push(`image ${image.name} is ${image.platform}, the site needs ${platform}`);
  }
  if (!manifest.chart?.archive) problems.push(`${MANIFEST}: no chart archive`);
  return problems;
}

/** Files that differ from SHA256SUMS: missing, changed, or present without a line. */
export function sumProblems(expected, actual) {
  const problems = [];
  for (const [file, sum] of expected) {
    if (!actual.has(file)) problems.push(`${file} is missing`);
    else if (actual.get(file) !== sum) problems.push(`${file} does not match its checksum`);
  }
  for (const file of actual.keys()) if (!expected.has(file)) problems.push(`${file} is not listed in ${SUMS}`);
  return problems;
}

export function parseSums(text) {
  const sums = new Map();
  for (const line of text.split('\n').filter(Boolean)) {
    const match = /^([a-f0-9]{64}) {2}(.+)$/.exec(line);
    if (!match) throw new Error(`${SUMS}: unreadable line ${JSON.stringify(line)}`);
    sums.set(match[2], match[1]);
  }
  return sums;
}

/**
 * Images a rendered profile would pull, checked against the bundle: each must come from
 * the site registry, carry a digest, and that digest must be the bundle's for the image.
 * `env` holds the image references in container environment variables (the tools image
 * the launcher starts).
 */
export function renderedProblems(manifests, bundle, registry, namespaceOnly = false) {
  const problems = [];
  const byName = new Map(bundle.images.map((image) => [image.name, image]));
  const references = [...renderedImages(manifests), ...renderedEnvImages(manifests)];
  for (const reference of new Set(references)) {
    const name = imageName(reference);
    const image = byName.get(name);
    if (!reference.startsWith(`${registry}/`)) problems.push(`${reference} is not in the site registry ${registry}`);
    if (!image) {
      problems.push(`${reference} is not in the bundle`);
      continue;
    }
    const digest = imageDigest(reference);
    if (!digest) problems.push(`${reference} has no digest`);
    else if (digest !== image.digest) problems.push(`${reference} has digest ${digest}; the bundle holds ${image.digest}`);
  }
  if (namespaceOnly) {
    // Opt in explicitly. A missing policy is never enough to infer fixed-only mode.
    const kinds = new Set(['Deployment', 'Service', 'Ingress', 'Secret', 'PersistentVolumeClaim', 'ServiceAccount',
      'PodDisruptionBudget', 'NetworkPolicy', 'ServiceMonitor', 'ConfigMap']);
    const documents = manifests.split(/^---$/m);
    if (!documents.some(doc => /^kind: Deployment$/m.test(doc) && /- name: api$/m.test(doc))) {
      problems.push('namespace-only verification requires the API Deployment');
    }
    if (documents.some(doc => /^kind:/m.test(doc) && !kinds.has(doc.match(/^kind: (.+)$/m)?.[1])) ||
        /- name: (?:launcher|ORBIT_LAUNCHER_URL|ORBIT_LAUNCHER_TOKEN)$/m.test(manifests)) {
      problems.push('namespace-only verification refuses launch authority or unexpected resource kinds');
    }
    if (!references.length) problems.push('no workload images found');
    return problems;
  }
  if (!/name: imagePrefixes/.test(manifests)) problems.push('images.allowedPrefixes is not set: worker profiles could start images from anywhere');
  if (!/pinned by digest/.test(manifests)) problems.push('images.requireDigest is not set: worker profiles could start images without a digest');
  return problems;
}

function renderedEnvImages(manifests) {
  return [...manifests.matchAll(/- name: ORBIT_LAUNCHER_TOOLS_IMAGE\n\s+value: "?([^"\s]+)"?/g)].map((match) => match[1]);
}

/** Chart values that pin every image to what the site registry holds. */
export function siteValues(bundle, registry) {
  const lines = [
    '# Generated by scripts/offline-bundle.mjs import. Pins every image to the digest the',
    '# site registry returned. Pass it after the profile values file.',
    `imageRegistry: ${registry}`,
    'images:',
    '  requireDigest: true',
    '  allowedPrefixes:',
    `    - ${registry}/`,
  ];
  const nested = {};
  for (const image of bundle.images) {
    const key = CHART_KEYS[image.name];
    if (!key) continue;
    const [top, sub] = key.split('.');
    nested[top] ??= {};
    if (sub) (nested[top][sub] ??= {}).digest = image.digest;
    else nested[top].digest = image.digest;
  }
  for (const image of bundle.images) {
    const key = FULL_REFERENCE_KEYS[image.name];
    if (key) (nested[key.split('.')[0]] ??= {}).image = `${registry}/${image.name}:${image.tag}@${image.digest}`;
  }
  for (const [top, value] of Object.entries(nested)) {
    lines.push(`${top}:`);
    for (const [key, inner] of Object.entries(value)) {
      if (typeof inner === 'string') lines.push(`  ${key}: ${inner}`);
      else lines.push(`  ${key}:`, ...Object.entries(inner).map(([k, v]) => `    ${k}: ${v}`));
    }
  }
  const tags = bundle.images.filter((image) => image.name.startsWith('orbit-worker-') && image.name !== 'orbit-worker-tools');
  lines.push(
    '# Worker profiles are created on site: set each profile image to',
    `# ${registry}/<name> and its tag to the tag@digest below.`,
    ...tags.map((image) => `#   ${image.name}: ${image.tag}@${image.digest}`),
  );
  return `${lines.join('\n')}\n`;
}

// ---------------------------------------------------------------- files

export function sha256File(file) {
  return new Promise((resolve, reject) => {
    const hash = createHash('sha256');
    createReadStream(file).on('data', (chunk) => hash.update(chunk)).on('error', reject).on('end', () => resolve(hash.digest('hex')));
  });
}

function listFiles(dir, base = dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name);
    return entry.isDirectory() ? listFiles(full, base) : [path.relative(base, full).split(path.sep).join('/')];
  });
}

async function writeSums(dir) {
  const lines = [];
  for (const file of listFiles(dir).filter((file) => file !== SUMS).sort()) lines.push(`${await sha256File(path.join(dir, file))}  ${file}`);
  writeFileSync(path.join(dir, SUMS), `${lines.join('\n')}\n`);
}

// Member names as the archive spells them (`index.json` or `./index.json`), by their
// normalised name.
const memberCache = new Map();
function tarMembers(archive) {
  if (!memberCache.has(archive)) {
    const names = execFileSync('tar', ['-tf', archive], { maxBuffer: 64 * 1024 * 1024 }).toString('utf8').split('\n').filter(Boolean);
    memberCache.set(archive, new Map(names.map((name) => [name.replace(/^\.\//, ''), name])));
  }
  return memberCache.get(archive);
}
const tarBytes = (archive, member) =>
  execFileSync('tar', ['-xOf', archive, tarMembers(archive).get(member) ?? member], { maxBuffer: 8 * 1024 * 1024 * 1024 });
const tarText = (archive, member) => tarBytes(archive, member).toString('utf8');

function tarBlobDigest(archive, digest) {
  return `sha256:${createHash('sha256').update(tarBytes(archive, `blobs/sha256/${digest.slice(7)}`)).digest('hex')}`;
}

/**
 * Problems with one image archive: its index must name exactly the recorded manifest, every
 * blob that manifest names must be in the archive with the content its name promises, and
 * the configuration must be for the recorded platform.
 */
export function archiveProblems(archive, image) {
  const problems = [];
  memberCache.delete(archive);
  const members = tarMembers(archive);
  if (!members.has('index.json') || !members.has('oci-layout')) return [`${image.name}: not an OCI image layout`];
  const entry = platformManifest(JSON.parse(tarText(archive, 'index.json')), image.platform);
  if (!entry) return [`${image.name}: the archive does not hold exactly one ${image.platform} image`];
  if (entry.digest !== image.digest) problems.push(`${image.name}: the archive holds ${entry.digest}, the manifest records ${image.digest}`);
  const blob = (digest) => `blobs/sha256/${digest.slice(7)}`;
  if (!members.has(blob(entry.digest))) return [...problems, `${image.name}: the image manifest blob is missing`];
  if (tarBlobDigest(archive, entry.digest) !== entry.digest) return [...problems, `${image.name}: the image manifest does not match its digest`];
  const manifest = JSON.parse(tarText(archive, blob(entry.digest)));
  for (const descriptor of [manifest.config, ...(manifest.layers ?? [])]) {
    if (!descriptor || !members.has(blob(descriptor.digest))) problems.push(`${image.name}: blob ${descriptor?.digest} is missing`);
    else if (tarBlobDigest(archive, descriptor.digest) !== descriptor.digest) problems.push(`${image.name}: blob ${descriptor.digest} does not match its digest`);
  }
  if (manifest.config && members.has(blob(manifest.config.digest))) {
    const config = JSON.parse(tarText(archive, blob(manifest.config.digest)));
    const actual = `${config.os}/${config.architecture}`;
    if (actual !== image.platform) problems.push(`${image.name}: the image is ${actual}, the manifest records ${image.platform}`);
  }
  return problems;
}

// ---------------------------------------------------------------- commands

// A missing value must never consume --dry-run or --expect. Parse and validate
// the whole command before touching a bundle, Docker or an output file.
function options(command, args) {
  const string = { type: 'string' };
  const list = { type: 'string', multiple: true, default: [] };
  const flag = { type: 'boolean' };
  const commands = {
    export: { out: string, tag: string, 'source-registry': string, image: list, only: string },
    verify: { registry: string, expect: string, values: list, 'namespace-only': flag, 'kube-version': string },
    import: { registry: string, expect: string, 'values-out': string, 'dry-run': flag },
  };
  if (!Object.hasOwn(commands, command)) throw new Error('use export, verify or import (see the header of this script)');
  const spec = { platform: string, ...commands[command] };
  const { values, positionals, tokens } = parseArgs({ args, options: spec, allowPositionals: true, tokens: true });
  const seen = new Set();
  for (const token of tokens) {
    if (token.kind !== 'option') continue;
    if (seen.has(token.name) && !spec[token.name].multiple) throw new Error(`duplicate --${token.name}`);
    if (token.value?.trim() === '') throw new Error(`--${token.name} needs a non-empty value`);
    if (token.value?.trim().startsWith('--')) throw new Error(`--${token.name} needs a value, not another option`);
    seen.add(token.name);
  }
  if (command === 'export') {
    if (positionals.length) throw new Error('export takes --out DIR');
  } else if (positionals.length !== 1 || !positionals[0].trim() || positionals[0].trim().startsWith('--')) {
    throw new Error(`${command} needs exactly one bundle directory`);
  }
  if (values.expect && !/^[a-f0-9]{64}$/i.test(values.expect)) throw new Error('--expect needs a SHA-256 checksum');
  const result = { directory: positionals[0] };
  for (const [name, value] of Object.entries(values)) {
    result[name.replace(/-([a-z])/g, (_, c) => c.toUpperCase())] = value;
  }
  return result;
}

const run = (command, args, opts = {}) => execFileSync(command, args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, ...opts });
const bomOf = () => JSON.parse(readFileSync(path.join(root, BOM_PATH), 'utf8'));

function gitState() {
  try {
    return {
      commit: run('git', ['rev-parse', 'HEAD'], { cwd: root }).trim(),
      clean: run('git', ['status', '--porcelain'], { cwd: root }).trim() === '',
    };
  } catch {
    return { commit: null, clean: false };
  }
}

async function exportBundle(opts) {
  const out = path.resolve(opts.out ?? '');
  if (!opts.out) throw new Error('export needs --out DIR');
  if (existsSync(out) && readdirSync(out).length) throw new Error(`${out} is not empty`);
  const platform = opts.platform ?? 'linux/amd64';
  const bom = bomOf();
  const version = opts.tag ?? resolvePointer(`${CHART}/Chart.yaml#appVersion`);
  const sourceRegistry = (opts.sourceRegistry ?? 'ghcr.io/opsifyhq/orbit').replace(/\/$/, '');
  const overrides = Object.fromEntries(opts.image.map((pair) => pair.split('=')));
  const sources = {};
  // --only exports some images, for trying the format; verify then reports the rest missing.
  const only = opts.only ? opts.only.split(',') : null;
  for (const name of requiredImages(bom).filter((name) => !only || only.includes(name))) {
    const entry = bom.images.find((image) => image.name === name);
    sources[name] = overrides[name] ?? (entry.origin === 'built' ? `${sourceRegistry}/${name}:${version}` : resolvePointer(entry.version));
  }
  for (const [name, source] of Object.entries(sources)) {
    const reason = mutableTag(imageTag(source));
    if (reason) throw new Error(`${name} (${source}) ${reason}: a bundle names each image by a release tag`);
  }

  mkdirSync(path.join(out, 'images'), { recursive: true });
  const images = [];
  for (const [name, source] of Object.entries(sources)) {
    const archive = `images/${name}.tar`;
    // Only what is already in the local image store, for exactly this platform.
    run('docker', ['save', '--platform', platform, '-o', path.join(out, archive), source]);
    const entry = platformManifest(JSON.parse(tarText(path.join(out, archive), 'index.json')), platform);
    if (!entry) throw new Error(`${source}: the saved archive does not hold exactly one ${platform} image`);
    images.push({ name, source, tag: imageTag(source), digest: entry.digest, platform, archive });
    console.log(`saved ${name} ${entry.digest}`);
  }

  mkdirSync(path.join(out, 'chart'));
  const packaged = run('helm', ['package', path.join(root, CHART), '-d', path.join(out, 'chart')]).trim();
  const chartArchive = `chart/${path.basename(packaged.split(': ').pop())}`;

  mkdirSync(path.join(out, 'profile'));
  for (const file of [BOM_PATH, bom.valuesFile, 'docs/development/disconnected-kubernetes.md']) {
    copyFileSync(path.join(root, file), path.join(out, 'profile', path.basename(file)));
  }
  mkdirSync(path.join(out, 'licenses'));
  for (const file of readdirSync(root).filter((file) => /^(LICEN[CS]E|NOTICE|COPYING)/i.test(file))) {
    copyFileSync(path.join(root, file), path.join(out, 'licenses', file));
  }

  const manifest = { schemaVersion: SCHEMA, version, platform, images, chart: { archive: chartArchive } };
  writeFileSync(path.join(out, MANIFEST), `${JSON.stringify(manifest, null, 2)}\n`);
  writeFileSync(path.join(out, 'sbom.cdx.json'), `${JSON.stringify(sbom(bom, manifest), null, 2)}\n`);
  writeFileSync(
    path.join(out, 'provenance.json'),
    `${JSON.stringify(
      {
        note: 'Unsigned. Records how the bundle was made; it does not prove it.',
        createdAt: new Date().toISOString(),
        source: gitState(),
        tools: { docker: run('docker', ['version', '--format', '{{.Server.Version}}']).trim(), helm: run('helm', ['version', '--short']).trim() },
        images: images.map(({ name, source, digest }) => ({ name, source, digest })),
      },
      null,
      2,
    )}\n`,
  );
  await writeSums(out);
  console.log(`Bundle written to ${out}: ${images.length} images, chart ${chartArchive}.`);
  console.log(`SHA-256 of ${SUMS}: ${await sha256File(path.join(out, SUMS))}`);
  console.log('Carry this value separately from the bundle and pass it to verify and import as --expect.');
}

/** A CycloneDX document from the inventory: what the bundle declares, not a scan. */
export function sbom(bom, manifest) {
  const components = manifest.images.map((image) => ({
    type: 'container',
    name: image.name,
    version: image.tag,
    hashes: [{ alg: 'SHA-256', content: image.digest.slice(7) }],
    purl: `pkg:oci/${image.name}@${encodeURIComponent(image.digest)}?tag=${image.tag}`,
  }));
  for (const component of bom.components) {
    let version;
    try {
      version = resolvePointer(component.version);
    } catch {
      version = 'unknown';
    }
    components.push({ type: 'application', name: component.name, version: String(version), description: `in ${component.in}` });
  }
  return {
    bomFormat: 'CycloneDX',
    specVersion: '1.5',
    version: 1,
    metadata: {
      component: { type: 'application', name: 'orbit', version: manifest.version },
      properties: [{ name: 'orbit:sbom-source', value: 'declared from deploy/offline/bill-of-materials.json; not a scan of the image contents' }],
    },
    components,
  };
}

export async function verifyBundle(dir, opts) {
  if (opts.namespaceOnly && !opts.values.length) return ['--namespace-only requires --values'];
  if (opts.values.length && !opts.registry) return ['--values needs --registry, the site registry the values point at'];
  const problems = [];
  const platform = opts.platform ?? 'linux/amd64';
  if (!existsSync(path.join(dir, SUMS))) return [`${SUMS} is missing`];
  if (opts.expect) {
    const actual = await sha256File(path.join(dir, SUMS));
    if (actual !== opts.expect.toLowerCase()) return [`${SUMS} has SHA-256 ${actual}, expected ${opts.expect}: this is not the bundle that was exported`];
  }
  const actual = new Map();
  for (const file of listFiles(dir).filter((file) => file !== SUMS)) actual.set(file, await sha256File(path.join(dir, file)));
  problems.push(...sumProblems(parseSums(readFileSync(path.join(dir, SUMS), 'utf8')), actual));
  if (!existsSync(path.join(dir, MANIFEST))) return [...problems, `${MANIFEST} is missing`];
  const manifest = JSON.parse(readFileSync(path.join(dir, MANIFEST), 'utf8'));
  const bom = existsSync(path.join(dir, 'profile/bill-of-materials.json'))
    ? JSON.parse(readFileSync(path.join(dir, 'profile/bill-of-materials.json'), 'utf8'))
    : bomOf();
  problems.push(...manifestProblems(manifest, bom, platform));
  for (const image of manifest.images ?? []) {
    const archive = path.join(dir, image.archive ?? '');
    if (!image.archive || !existsSync(archive)) problems.push(`${image.name}: archive ${image.archive} is missing`);
    else problems.push(...archiveProblems(archive, image));
  }
  if (opts.values.length) {
    const args = ['template', 'orbit', path.join(dir, manifest.chart.archive), '-n', 'orbit', '--kube-version', opts.kubeVersion ?? '1.31.0'];
    for (const file of opts.values) args.push('-f', file);
    try {
      problems.push(...renderedProblems(run('helm', args), manifest, opts.registry.replace(/\/$/, ''), opts.namespaceOnly));
    } catch (error) {
      problems.push(`the chart does not render with these values: ${String(error.stderr || error.message).trim()}`);
    }
  }
  return problems;
}

async function importBundle(dir, opts) {
  if (!opts.registry) throw new Error('import needs --registry HOST/PATH');
  const registry = opts.registry.replace(/\/$/, '');
  const problems = await verifyBundle(dir, { ...opts, values: [] });
  if (problems.length) return problems;
  const manifest = JSON.parse(readFileSync(path.join(dir, MANIFEST), 'utf8'));
  const resolved = [];
  for (const image of manifest.images) {
    const target = `${registry}/${image.name}:${image.tag}`;
    const steps = [
      ['docker', ['load', '-i', path.join(dir, image.archive)]],
      ['docker', ['tag', image.source, target]],
      ['docker', ['push', '--platform', image.platform, target]],
    ];
    if (opts.dryRun) {
      for (const [command, args] of steps) console.log([command, ...args].join(' '));
      continue;
    }
    let output = '';
    for (const [command, args] of steps) output = run(command, args);
    const pushed = /digest: (sha256:[a-f0-9]{64})/.exec(output)?.[1];
    if (pushed !== image.digest) return [`${image.name}: the registry stored ${pushed ?? 'no digest'}, the bundle holds ${image.digest}`];
    resolved.push({ name: image.name, reference: `${target}@${pushed}` });
    console.log(`pushed ${target}@${pushed}`);
  }
  const values = siteValues(manifest, registry);
  if (opts.dryRun) {
    console.log(`\n${values}`);
    return [];
  }
  const valuesOut = opts.valuesOut ?? 'values-site-images.yaml';
  writeFileSync(valuesOut, values);
  writeFileSync(`${valuesOut}.record.json`, `${JSON.stringify({ importedAt: new Date().toISOString(), registry, resolved }, null, 2)}\n`);
  console.log(`Wrote ${valuesOut}. Check it with: node scripts/offline-bundle.mjs verify ${dir} --registry ${registry} --values <profile values> --values ${valuesOut}`);
  return [];
}

async function main() {
  const [command, ...rest] = process.argv.slice(2);
  const opts = options(command, rest);
  let problems = [];
  if (command === 'export') await exportBundle(opts);
  else if (command === 'verify') {
    problems = await verifyBundle(path.resolve(opts.directory), opts);
    if (!problems.length) console.log(`Bundle OK: ${opts.directory}`);
  } else {
    problems = await importBundle(path.resolve(opts.directory), opts);
  }
  if (problems.length) {
    for (const problem of problems) console.error(`offline-bundle: ${problem}`);
    process.exit(1);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(`offline-bundle: ${error.message}`);
    process.exit(1);
  });
}
