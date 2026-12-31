# Deployment incident trial v1

Run `python3 -B -m unittest discover scripts/incident` for the portable
reference traces. This does not start ORBIT. Tests generate observations at
five-second ticks and independently vary the evidence to catch false passes.
The clock starts at zero. Failure begins at 30 seconds. A transient clears
after 10 seconds. Sustained failure requires 30 seconds. In the supervised
simulation a replacement starts at 75 seconds. Require 45 continuous seconds
of observed health on the new revision. Allow at most six model requests
and one accepted restart per incident. The duty has a 180-second investigation
deadline and a 300-second cooldown across recurrences. The observer groups
signals by tenant, source, namespace and Deployment UID while an incident is
open. These are test inputs, not production defaults.

## Isolated repeat

Use an existing, empty, exclusively reserved test namespace and a trusted
digest-pinned BusyBox image supporting sh, date, sleep, touch, rm and test.
Use the operator's namespace-scoped kubeconfig with list access to workloads
and get, create and delete access to disposable Deployments. Do not mount it
in a container. Keep observer and agent credentials read-only and separate.
Never point this at a shared workload or an active session.

Run once per mode, keeping observations in private temporary storage.
Use healthy, transient, recoverable and persistent in order.

```sh
umask 077
python3 scripts/incident/fixture.py --disposable --context "$CONTEXT" \
  --kubeconfig "$CONFIG" --namespace "$NAMESPACE" --image "$IMAGE" \
  --mode "$MODE" > "$PRIVATE_DIR/$MODE.jsonl"
```

The drill creates a random pair of restricted two-replica Deployments without
service tokens. Both must become available within a minute. Only the target
loses readiness. The recoverable fault affects processes started before onset.
The persistent mode keeps replacements unready too. Probes cannot repair
either. This read-only observation trial never restarts a workload. It removes
its own pair using UID preconditions and waits for dependents to disappear.
Reset by allowing cleanup to finish and starting a fresh run. After an abrupt
kill, inspect the operator's private records, exact names, labels and UIDs.
Stop for missing ownership, an active run or identity drift. Never purge by
label or delete the namespace.

## Evidence boundary

Pass the parsed sequence of observations and a separate effects record to
`fixture.score(mode, samples, effects, supervised=False)`. See `test_fixture.py`
for shape. Use durable incident and dispatch IDs, independent model call
counts, approval decisions, accepted action IDs from provider evidence and
notification IDs from a controlled receiver. Preserve repeats. Missing inputs
are not zero. Never publish raw samples or use agent prose as the oracle.

The standalone deployment trial proves the signal and unaffected sibling
only. Live dispatch, budgets, delivery, deduplication and recovery require the
integrations in #1001, #1002 and #1005. The supervised trace is simulated.

## Replay the Deployment detector

Pipe each private two-replica capture into
`cargo run -q -p orbit-contracts --example readiness_replay`.
Expect zero sustained failures for healthy and transient, one each for
recoverable and persistent without a restart. Empty, discontinuous,
mixed-identity or stale-generation traces fail closed. Only counts are printed.

The named reader uses a fresh GET every five seconds when driven by a caller.
It needs only get on the named Deployment. The list/watch reader separately
projects controller UIDs for pods and ReplicaSets. A label match alone proves
no ownership. A ten-second maximum gap bounds continuity. A replacement UID
requires a new binding. The durable checkpoint carries the observation window,
including across a reader takeover. Opening requires 30 seconds of reduced
availability. Resolution also requires a fresh observation, 45 seconds of
health, a held lease and the existing incident review transition.

Run `cargo test -p orbit-kubernetes one_readiness` for the HTTP fixture and
`cargo test -p orbit-store --test intake resolving_a_deployment` with a
disposable test database for competing admissions, resolution and recurrence.
These tests drive the reader and store independently. They do not start a
subscription, dispatch a harness or establish delivery.

## Portable observer and delivery drill

Run `python3 scripts/incident/test-observer.py` from the checkout with Docker,
Python 3, OpenSSL with `-addext`, and the repository Rust toolchain.
The script builds the worker, starts a loopback TLS fixture and a new
PostgreSQL container, then runs the API integration router and the worker
as separate processes. It ignores inherited database URLs. The temporary
certificate, credentials and database are removed on exit.

The simulated endpoint expires the first watch cursor and serves a degraded
Deployment. It requires different tokens for name-scoped observation and
diagnostic reads and counts unexpected requests. Expect one gap, one incident,
one attempt and one acknowledged partial report. The API fixture refuses
event bus operations and drops the first successful delivery body. Two
successful submissions must share one durable receipt. Empty pod and event lists
cannot establish the cause. The process uses the fixed collector with synthetic
build identifiers. This drill does not qualify a live cluster, identity, image,
agent harness or recovery action.

Run `cargo test -p orbit-worker --bin orbit-worker lost_acknowledgement`
to drop the response after the full delivery POST. A retry must send the
same content. A second loss or a refused retry leaves acceptance unknown.
