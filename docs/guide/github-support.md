# GitHub support and release checks

**Release verification is pending.** The [baseline runbook and results](../development/github-smoke.md)
record one live approved change and one refused push on 12 December 2026.
The release candidate still needs both live installation checks below. The tag CI
gate for this evidence is temporarily disabled; the evidence remains a required
manual check before relying on this journey for a production sign-off.

## What has been tested

| Path | Evidence and limits |
|---|---|
| Labelled issue to tested PR | [Live baseline](https://github.com/opsifyhq/orbit/pull/640) on ORBIT `e46b36db`, OpenCode 2.3.0, harness-managed `opencode-go/deepseek-v4.1-flash`, one pipeline agent. A failing test passed on the pushed commit. One claim and one linked PR took 3 min 4 s. |
| Placement and permissions | [Baseline setup](https://github.com/opsifyhq/orbit/pull/640) used a long-lived Docker worker on macOS arm64 with a read-only OpenCode sign-in mount, loopback Compose, dev auth, one repository and Prepare level 3 with `writes`. A reviewer used the API. No worker setup was attached. Direct CLI injection was off by configuration. The actual process environment was not inspected. |
| Rejection | [Live refusal](https://github.com/opsifyhq/orbit/pull/640) left no branch or PR after another poll. The baseline marked the refused task done. [Queue regressions](https://github.com/opsifyhq/orbit/pull/649) check the failure label, lack of retries and verified links with a local server. Repeat live before sign-off. |
| Approval UI and interruption | [Browser checks](https://github.com/opsifyhq/orbit/pull/637) and [queue recovery](https://github.com/opsifyhq/orbit/pull/638) use Chromium, the Claude Code adapter with a CLI substitute, a real broker and local Git and HTTP fixtures. The API survives a pending decision. Worker loss and unconfirmed writes require [operator review](agent-teams.md#recover-a-queue-item). |
| First result | [Local install](https://github.com/opsifyhq/orbit/pull/639) and [read-only guide](https://github.com/opsifyhq/orbit/pull/641) use a mock worker without a model key. The guide's browser test reads a controlled issue with no writes. |
| Network and tokens | [Loopback defaults](https://github.com/opsifyhq/orbit/pull/632) restrict inbound host ports. Enforce egress at the infrastructure boundary. [Agent restrictions](https://github.com/opsifyhq/orbit/pull/633) reject unsupported host policies and per-run output caps. Provider response limits do not bound total run usage. |
| History | [Dispatch manifests](https://github.com/opsifyhq/orbit/pull/636) capture resolved identity and policy on the first worker context per attempt. Missing image digests, versions and older runs remain unknown. |

For what works across ORBIT, see [What works and what was tested](what-works.md); this
page is the maintainers' record and checklist for the GitHub journey. Other models, harness versions, direct CLI credentials, launched workers, Kubernetes,
protected branches and multi-agent configurations are unverified for this journey.
The worker's GitHub writes and the queue's automatic issue labels and comments
are separate. The latter need Issues write permission even for a rejected push.

## Rehearse locally

Follow the [browser setup](../development/ui-test-plan.md#browser-approval-regression)
and run `./scripts/review/test.sh`. To repeat with an upgrade, build the previous
stable tag in a separate checkout with `cargo build --locked --bin orbit-api`.
Set `PREVIOUS_ORBIT_API` to that binary's absolute path and rerun the script.
A disposable PostgreSQL instance starts with the old API, agent, encrypted
connection and worker token. The candidate API migrates the same database.

On 12 December 2026 both the clean and v0.41.1 upgrade rehearsals passed on
a local merge of the milestone drafts. At 1280 and 360 pixels only approvals
produced a PR request. Rejection, expiry and cancellation produced zero.
Restart during approval and response loss each produced one PR per case.
Worker loss after a push left one branch and zero PRs. These rehearsals
exclude live label polling, model behaviour and external GitHub requests.

## Release checklist

Use only an authorized disposable repository and dedicated installations.
Never include tokens, prompts, private issue text or raw service logs in reports.

1. Freeze a candidate commit after the version bump. Build all images from it.
   Record the SHA, image digests, OpenCode version from `versions.json`, model,
   placement, network controls, approval mode and direct CLI switches.
2. Run the [live procedure](../development/github-smoke.md)
   once from a clean install and again after upgrading the previous stable tag.
   Preserve the old database and encryption key for the upgrade. Check access
   to the existing agent and connection. Disable direct CLI credentials.
3. For each installation, restart the API with a push approval pending. Reopen
   the same decision. Check repository, branch and diff before approving. Verify
   the test fails then passes, the remote commit matches and exactly one PR
   exists across open and closed states after another poll.
4. Use new issues and branches for rejection and cancellation. Refuse one push
   and cancel another while pending. Reload, confirm stale actions are unusable
   and verify zero remote branches or PRs for those two attempts. Record queue
   outcomes, elapsed times, approval audit and any unresolved limitations.
5. Disable polling, remove the fixture resources in runbook order and revoke
   the temporary credential. Have a reviewer inspect both redacted reports.
6. Commit only `release-evidence/vX.Y.Z.json` after the tested revision. Use
   the following shape, replacing all placeholders with observed results.
   Keep the file absent while a case is unverified.

```json
{
  "version": "vX.Y.Z",
  "upgradeFrom": "vPREVIOUS",
  "revision": "40-character tested commit",
  "opencode": "2.3.0",
  "fresh": {
    "environment": "live",
    "report": "URL of the fresh-install GitHub issue or PR report",
    "matchingPrs": 1,
    "testsPassed": true,
    "pendingApprovalRecovered": true,
    "rejectionBlocked": true,
    "cancellationBlocked": true,
    "directCliDisabled": true,
    "remoteDiffVerified": true
  },
  "upgrade": {}
}
```

Fill `upgrade` with the same fields and its own report link. Separate GitHub
comment anchors on one issue are acceptable. Commit the tested revision in
the release branch's history. A squash that drops it invalidates the record.
Run `python3 scripts/check-github-release.py vX.Y.Z` from the committed tree
with full history and tags. The check validates the revision, version and
attestations offline; a human must still verify the linked evidence. The tag CI
gate that enforced this record is temporarily disabled (see `.github/workflows/ci.yml`),
so re-enable it before making the live evidence mandatory for releases again.
