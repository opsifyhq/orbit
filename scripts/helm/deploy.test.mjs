import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

// Runs scripts/deploy.sh with stand-ins for kubectl and helm and returns the values files
// that helm was given after the operator's own.
function run(owner, args) {
  const dir = mkdtempSync(join(tmpdir(), 'orbit-deploy-'));
  const program = (name, body) => {
    writeFileSync(join(dir, name), '#!/usr/bin/env bash\n' + body);
    chmodSync(join(dir, name), 0o755);
  };
  const calls = join(dir, 'calls');
  writeFileSync(calls, '');
  program('kubectl', `echo "kubectl $*" >> "$CALLS"
case "$*" in
  *jsonpath=*managed-by*release-name*) printf '%s' "$OWNER" ;;
  *jsonpath={.data.worker-token}*) printf 'orbit_wk_fixture' | base64 ;;
  *) ;;
esac
`);
  program('helm', `echo "helm $*" >> "$CALLS"
if [[ $1 == template ]]; then echo 'synthetic secret'; fi
while (( $# )); do
  if [[ $1 == -f && $2 != values-own.yaml ]]; then cat "$2"; fi
  shift
done
`);
  try {
    const result = spawnSync('bash', ['scripts/deploy.sh', ...args], {
      encoding: 'utf8',
      env: { CALLS: calls, PATH: dir + ':' + process.env.PATH, TMPDIR: dir, OWNER: owner, KUBE_CONTEXT: 'none', VALUES: 'values-own.yaml' },
    });
    return { ...result, calls: readFileSync(calls, 'utf8') };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function deploy(owner) {
  const result = run(owner, []);
  assert.equal(result.status, 0, result.stderr);
  return result.stdout;
}

test('client previews render locally without a namespace, Secret lookup or manifest output', () => {
  for (const flag of ['--dry-run', '--dry-run=client']) {
    const result = run('Helm/orbit/orbit', ['--set', 'mcp.enabled=true', flag]);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.calls.trim(), /^helm template orbit .* --namespace orbit .* --set mcp.enabled=true$/);
    assert.doesNotMatch(result.stdout, /synthetic secret|orbit_wk_fixture/);
  }
});

test('target overrides and ambiguous preview flags fail before either command runs', () => {
  for (const arg of ['-n', '-nother', '-inother', '--namespace=other', '--kube-context', '--kubeconfig=other',
    '--create-namespace', '--debug', '--dry-run=none', '--dry-run=server']) {
    const result = run('', [arg]);
    assert.equal(result.status, 1, arg);
    assert.equal(result.calls, '', arg);
  }
});

test('install only reads namespace resources and keeps the selected target', () => {
  const result = run('', ['--wait', '--timeout', '5m']);
  assert.equal(result.status, 0, result.stderr);
  const calls = result.calls.trim().split('\n');
  assert.equal(calls.length, 3);
  assert.match(calls[0], /^kubectl --context none -n orbit get secret orbit-secrets /);
  assert.match(calls[1], /^helm --kube-context none upgrade --install orbit .* --namespace orbit .* --wait --timeout 5m$/);
  assert.equal(calls[2], 'kubectl --context none -n orbit get pods,svc,ingress');
});

test('deploy.sh reuses worker tokens only from the Secret that this release made', () => {
  assert.match(deploy('Helm/orbit/orbit'), /worker:\n {2}token: 'orbit_wk_fixture'/);
  // The operator's Secret, a copy of a Secret of another release, and one of another namespace.
  for (const owner of ['//', 'Helm//', 'Helm/other/orbit', 'Helm/orbit/other']) {
    assert.doesNotMatch(deploy(owner), /token/, owner);
  }
});
