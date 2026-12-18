# Fixed worker sizing overlays for 0.42.0

Apply the matching file after your service and authentication values and before
values-namespace.yaml. Issue a scoped worker token separately. These overlays
do not enable workers or supply credentials. No launcher or generated Job is
part of this budget.

| File | Workload assumption | Fixed worker request and limit | Storage request and limit |
| --- | --- | --- | --- |
| small.yaml | single synthetic task at a time | 100m / 1 CPU, 128 / 512 MiB | 64 MiB / 2 GiB |
| standard.yaml | two independent small tasks | 250m / 1 CPU, 256 MiB / 1 GiB | 256 MiB / 3 GiB |
| production.yaml | two slots, two API and web replicas, external durable services | 500m / 2 CPU, 512 MiB / 2 GiB | 512 MiB / 4 GiB |

Only the small point was measured. Use the other two as estimates. The
production overlay alone supplies neither production security nor availability.
Check storage quotas and worker.workspace.sizeLimit separately. The storage
limit includes writable layers and logs. A workspace cap can bind first.

## Reproduction and limits

Run scripts/helm/capacity.py with the lifecycle.py repeat arguments, disposable
bundled data services and cgroup v2. It creates a single-slot agent, checks API
reads, executes one warmup, one steady task and two four-request bursts,
then hashes 64 MiB of synthetic data in the worker. A server dry run separately
checks an invalid CPU request above its limit. No quota or policy is changed.

A Linux amd64 container rehearsal with the 0.42.0 application and cached images
reached worker readiness in 17.3 s including bootstrap. The steady task took
1.07 s. Burst drain times including retry delays were 4.45 and 4.97 s.
Agent admission was the first constraint. Each burst saw nine HTTP 429
responses and at most one sampled queued execution. Bounded backoff on
explicit refusal yielded ten distinct successful results including warmup.
The worker cgroup measured 49,938,432 idle bytes, 60,416,000 peak bytes,
322,479 CPU microseconds during the sample and zero throttled microseconds.
No container restarted. These numbers characterize this synthetic run only.
They do not estimate native throughput, model latency or an approval backlog.

## Sizing method

For each pod use the larger of the sum of running containers and the largest
sequential init request per resource. Add pod overhead, multiply by replicas
and include surge capacity. Sum API, web, PostgreSQL, NATS, MCP and each fixed
pool separately. Include resident tools in the worker measurement. Size PVCs
from data growth, retention, recovery scratch and backup windows separately.
Budget external dependencies at their operator boundary.

Where a separate platform supplies a launcher, add the launcher plus the peak
admitted Jobs including tools and waiting approvals. Bound parallel starts and
approval duration before testing pressure. Check actual namespace quotas,
LimitRange defaults, pending reasons, CPU throttling, cold starts, queue age and
restarts. Repeat with representative workloads before raising concurrency.
The dry run does not exercise quota exhaustion, launch recovery or approval waits.
