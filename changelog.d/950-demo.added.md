- The demo shows an approval without a model key or an account (#950). The seeded agent
  "Demo: Notes Keeper" reads demo notes through the worker's tool broker, asks to add
  one and waits in **Approvals**; approving writes the note, rejecting ends the run with
  nothing written. The mock connector is now served by the broker (notes in the worker's
  memory), the mock harness has a scripted `notes` run, and `./scripts/start-local.py`
  ends on the waiting approval. The GitLab and Telegram demo agents, which could not run
  on a fresh installation, are no longer seeded. Demo data is marked and can be removed
  in one step under **Settings → General** (`DELETE /api/v1/settings/demo`). See
  [Try it with the demo](docs/guide/approvals.md#try-it-with-the-demo). **Upgrade:**
  update workers together with the API: a worker from before this release does not
  claim runs of an agent bound to a mock connection. An installation that was seeded
  before keeps its three old demo agents: they are not replaced and the new button does
  not remove them, so delete them under **Agents**. A local quick-start stack gets the
  new demo after a reset (`down -v`).
