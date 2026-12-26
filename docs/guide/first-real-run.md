# From the demo to a real run

The quick start gives you a working ORBIT, but its worker uses the **mock harness**. The
mock harness only simulates a run: it calls no model and writes a canned answer. This page
takes you from that demo to a run that a real model does.

The checklist **Get your first agent running** on **Overview** follows the same path and
links to each step. It is done when a run on a real harness has succeeded. You need four
things:

1. A [worker](worker-profiles.md) that runs a real [harness](harnesses.md): OpenCode, Pi
   or Claude Code. **Add a worker** also makes that harness the default, so no run has to
   ask for it.
2. A [model provider](providers.md), unless the harness signs in with its own account.
3. An agent, with its model when a provider serves it.
4. A run.

The worker and the provider can be set up in either order; this page starts with the
provider, because it decides how the worker signs in.

Adding providers needs `providers:write`. Creating and launching worker setups needs
`settings:write`. See [what each role can do](rbac.md#what-each-role-can-do).

## 1. Add a model provider

One combination has run live from an issue to a pull request: OpenCode 2.3.0 with a
harness-managed model, on a long-lived Docker worker
([the recorded run](../development/github-smoke.md#recorded-run-12-december-2026)). The
table at [the end of this page](#what-has-been-verified-and-what-has-not) says what was
tested for the others.

Open **Connections → Model providers** and choose **New provider**. The **Type** section
offers three types. Pick by where the model is and who holds the key:

| You have | Pick | What to fill in |
|---|---|---|
| An API key for a hosted service with an OpenAI-style API | **OpenAI-compatible** | Under **Fill in from**, choose OpenAI, OpenRouter, DeepSeek, Google Gemini or Azure OpenAI to fill the **Base URL**, or keep "Custom endpoint" and type it. Put the key in **Credential**. |
| An Anthropic API key | **Anthropic** | The key in **Credential**. The base URL defaults to `https://api.anthropic.com/v1`. |
| A model server you run yourself (vLLM, LiteLLM, a gateway, any `/v1` API) | **OpenAI-compatible** | The server's address in **Base URL**, for example `http://models.example.com:8000/v1`. **Credential** is optional. |
| A harness that signs in by itself, for example an OpenCode Go subscription or Claude Code | **Harness-managed** | The **Harness** and the **Provider name in the harness**. Leave **Credential** empty: the harness normally signs in itself. |

Then fill in **Models**: the **Model list** and the **Default model**. OpenAI-compatible
and Anthropic providers need a default model. Choose **Create provider**.

Two things to know about a model server you run yourself:

- The address must be reachable from the ORBIT API (it runs the test) and from the worker
  (the harness calls the model from there). Inside a container, `localhost` is the
  container itself, not your machine.
- ORBIT refuses loopback addresses unless an administrator allows the host. See
  [An address is refused by the outbound policy](troubleshooting.md#an-address-is-refused-by-the-outbound-policy).
- On the local quick start the API and the workers run in containers, so use an address
  the containers can reach, for example your machine's address on your own network. A
  private address is allowed by default. To allow a host the policy refuses, set
  `ORBIT_OUTBOUND_ALLOWED_HOSTS` in `.env` and run `./scripts/start-local.py` again;
  Compose gives the setting to the API, the worker and the launcher.

## 2. Test the provider

Choose **Test connection** in the provider form or on the provider's page.

What the test does: it asks the endpoint for its model list (`/models`) with the stored
credential. It tells you whether the endpoint answered and how its list differs from the
one you saved.

What the test does not do: it sends no prompt, so it does not prove that the model
answers or that your key may use a particular model. Only a run proves that.

The list then shows the provider as **Reachable** or **Test failed**, with the reason.
A harness-managed provider cannot be tested: the harness signs in, so the list shows it
as **Enabled**. If the key is refused, see
[The model key is refused](troubleshooting.md#the-model-key-is-refused).

## 3. Get a worker for a real harness

A worker offers one or more harnesses. The quick-start worker offers only `mock`, so a
run that asks for OpenCode, Pi or Claude Code stays Queued until another worker is
online. Each harness needs its own way to reach the model:

| Harness | With a provider ORBIT manages (OpenAI-compatible or Anthropic) | With its own sign-in (Harness-managed) |
|---|---|---|
| **OpenCode** | Nothing more. ORBIT hands the endpoint and the key to the harness for each run. | The file from `opencode auth export`, made on a machine where OpenCode is signed in. |
| **Pi** | Nothing more. ORBIT hands the endpoint and the key to the harness for each run. | The Pi agent directory (`~/.pi/agent`) of a machine where Pi is signed in. |
| **Claude Code** | Not possible. Claude Code cannot use a provider ORBIT manages. | A [worker variable set](worker-profiles.md#worker-variables) that sets `ANTHROPIC_API_KEY` (an Anthropic API key) or `CLAUDE_CODE_OAUTH_TOKEN` (from `claude setup-token`) from a stored secret. |

The sign-in files contain secrets. Keep them out of Git, chat and logs.

### On Kubernetes

1. For OpenCode or Pi with its own sign-in, an operator first stores the sign-in as a
   Kubernetes Secret. [Harness workers](../development/deployment.md#harness-workers-opencode-and-pi)
   has the commands. The Secret name must match the installation's allowlist (by default
   `orbit-opencode-auth*` and `orbit-pi-auth*`).
2. Open **Settings → Workers** and choose **Advanced setup**. (With a provider ORBIT manages,
   **Add a worker** is enough: pick the harness and choose **Start worker**.)
3. In **Runtime**, check the **Name**, pick the **Harness** and the **Target**
   (Kubernetes). For a sign-in Secret, enter its name under **Harness auth secret**.
   Leave that field blank when the agent uses a provider ORBIT manages.
4. For Claude Code, attach the variable set with the key in the **Variables** section.
5. Choose **Create setup**, then **Launch** on the setup's card. The worker appears under **Live
   workers** when it reports in. A setup that shows **Disabled** cannot be launched: choose
   **Enable setup** in its menu first.

### On the local quick start

The quick-start stack includes the launcher, so ORBIT starts the worker for you there too.
These steps have not been run for this page.

1. Build the worker image for your harness. The local stack starts workers from images you
   build yourself, tagged `:dev`, and the quick start builds only the mock worker image
   (`orbit-worker:dev`). From the repository root, run the one for your harness:

   ```bash
   # OpenCode
   docker build --build-arg WORKER_BASE=orbit-worker:dev \
     -f deploy/docker/worker-opencode.Dockerfile -t orbit-worker-opencode:dev .
   # Pi
   docker build --build-arg WORKER_BASE=orbit-worker:dev \
     -f deploy/docker/worker-pi.Dockerfile -t orbit-worker-pi:dev .
   # Claude Code
   docker build --build-arg WORKER_BASE=orbit-worker:dev \
     -f deploy/docker/worker-claude.Dockerfile -t orbit-worker-claude:dev .
   ```

2. Give the harness its sign-in, from the table above. With a provider ORBIT manages,
   OpenCode and Pi need nothing here.
   - OpenCode or Pi with its own sign-in: set `ORBIT_OPENCODE_AUTH_HOST_PATH` (the exported
     file) or `ORBIT_PI_AGENT_HOST_DIR` (the Pi agent directory) in `.env` to the path on
     your machine. Then run `./scripts/start-local.py` again, so the launcher is recreated
     with the new setting.
   - Claude Code: create the variable set first, under **Settings → Workers → Worker
     variables**. See [Worker variables](worker-profiles.md#worker-variables).
3. Open **Settings → Workers** and choose **Add a worker**. Pick the **Harness**, for Claude
   Code also the variable set under **Variable set with the login**, and choose **Start
   worker**. See [Add a worker](worker-profiles.md#add-a-worker).
4. Check that the worker appears under **Live workers** with your harness. Until it does,
   a run for that harness stays Queued.

You can also skip steps 3 and 4: when you start work and no matching worker is online,
Start work creates a setup named `Auto: <harness>`, enables it and launches it. See
[Choose where it runs](start-work.md#choose-where-it-runs). The image from step 1 and the
sign-in from step 2 are still needed.

## 4. Set the model on the agent

A new agent made with **Guided setup** asks for the model on its review step, and takes the
only provider you have. For an agent that exists already, open the agent, choose **Edit** and go to the **Model** section of Agent Studio.

1. Pick the **Model provider**. Picking one also settles who manages the model: ORBIT for
   an OpenAI-compatible or Anthropic provider, the harness for a harness-managed one.
2. Enter the **Model**. With a provider ORBIT manages the model is required. With the
   harness, leave it empty to use the provider's default.
3. Choose **Save changes**. This creates a new version of the agent.

**Who manages the model** is under **Advanced** in the same section, for the cases where
you need to set it yourself. For Claude Code, choose **The harness** there. ORBIT passes the **Model** to Claude Code as its
`--model` option. These steps have not been tried on screen with Claude Code for this
page.

A demo agent works for this. You can also create your own under **Agents → New agent**;
see [Agents](agents.md).

## 5. Run it

1. Choose **Start work** in the sidebar and pick the agent under **Who does the work?**.
2. Describe the task under **What should be done?**
3. The run uses the default harness. To use another one, open **More options** and set
   **Harness** under **Where should it run?**. The page says whether a matching worker is
   online.
4. Choose **Start work** and follow the timeline.

To change the default later, someone with `settings:write` (an Owner) can set
**Harness** under **Settings → General → Installation default harness**. A schedule needs that default, or a harness on the agent; see
[A schedule never fires](troubleshooting.md#a-schedule-never-fires).

If the run stays Queued, see [A run stays Queued](troubleshooting.md#a-run-stays-queued).

## What has been verified, and what has not

ORBIT marks a harness "available" only after tests against the real harness program. That
is not the same as a run against every model service. This is what the handbook records:

| Part | Status |
|---|---|
| OpenCode adapter | Tested against the OpenCode 2.3.0 program. One live run from a GitHub issue to a pull request used OpenCode 2.3.0 with a harness-managed model (`opencode-go/deepseek-v4.1-flash`); see [the recorded run](../development/github-smoke.md#recorded-run-12-december-2026). |
| Pi adapter | Tested against the Pi 1.5.2 program. |
| Claude Code adapter | Tested against Claude Code 2.1.337. One run with a real model on macOS arm64, signed in with the program's own login. The `ANTHROPIC_API_KEY` path ran only with a scripted stand-in for the model. |
| Providers ORBIT manages, with OpenCode and Pi | Implemented and covered by automated tests. The handbook records no run against a named hosted service. Treat OpenAI, OpenRouter, DeepSeek, Google Gemini, Azure OpenAI and the Anthropic type as not verified against the live service. |
| **Test connection** | Checks the model list only, as described above. |
| Mock harness | Simulates. It never calls a model. |

The tested versions and what each test covers are in the
[harness adapter contract](../architecture/runtime-contract.md). Run one short task of
your own before you rely on a combination that is not in this table.
