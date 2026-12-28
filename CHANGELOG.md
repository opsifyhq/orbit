# Changelog

All notable changes to ORBIT are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the
project adheres to [Semantic Versioning](https://semver.org/).

Release process: [docs/development/releasing.md](docs/development/releasing.md).

## [Unreleased]

## [0.47.0] - 2026-12-28

### Added

- From Start work, check the declared read permissions of a Kubernetes connection before planning a namespace assessment. Effective access still needs verification (#667).
- An agent can ask once for a commit, its push and its pull or merge request with the new
  `repo.deliver` capability of the GitHub and GitLab connectors. The reviewer reads the
  commit that will be pushed; each step keeps its own record, and nothing is retried when
  one fails (#672). See [the approvals guide](docs/guide/approvals.md#one-review-for-commit-push-and-request).
  **Upgrade:** no agent gets the capability by itself; tick it on the connection and the
  agent, next to commit, push and the pull or merge request. Upgrade the API before the
  workers.
- **Executions** finds a run by its ID and by what its actions were aimed at, such as
  `example/docs`, and the search in the sidebar opens a run by its ID. Targets are kept from
  this version on (#989).
- **Schedules** links to the last run a schedule started, with its status, and pausing asks
  first and says that a run already started goes on (#989).
- A failed action in a run names and links the connection it used. When the service refused
  the credential (401), the connection's last check shows as failed, until it is checked
  again or gets a new credential (#989).
- Dates with a time name their time zone (#989).
- The Helm chart can configure the launcher: `launcher.extraEnv` sets its variables, such as
  `RUST_LOG` or `ORBIT_LAUNCHER_JOB_DEADLINE_SECONDS`. `extraEnv` still reaches only the API
  and the fixed workers.
- Bind a read-only Deployment observer to one duty version and admit sustained readiness failures once across reader takeovers.
- Review a bounded, read-only Deployment diagnosis and verify its internal delivery receipt in the incident history (#1002).
- Agent teams, model providers, variable sets, worker setups and tool rules say with
  `canManage` whether the caller may change them.
- A change of an agent, connection, notification, provider, variable set or worker setup
  takes `expectedUpdatedAt`, as agent teams did: when somebody else saved in between, the
  answer is 409 and nothing is overwritten.
- The list of worker setups says with `envMappingIds` which variable sets each one uses.
- A worker launch says with `singleExecution` that it was started for one run.
- The API reference describes every group of routes and the body of each `PATCH`.
- The audit log records role changes and new people through single sign-on, and starting,
  stopping and removing a worker by hand.
- **Settings → General → Tool policies** lists the tool policy rules and lets you add one,
  switch one off or delete one; they were API only (#19). The team form's work source has
  fields for the three label names and for a result check (#668). Two new handbook pages:
  **What works and what was tested** (#666) and **Back up, upgrade and restore** (#711).

### Changed

- `ORBIT_DEV_ORG_SLUG` and `ORBIT_DEV_ORG_NAME` are gone. They were read and never used. The
  first organization is named by `ORBIT_DEFAULT_ORG_SLUG` and `ORBIT_DEFAULT_ORG_NAME`
  (#997).
- Mail outputs log a CA bundle file that cannot be read, as every other outbound connection
  does (#997).
- The API reference says that an empty capability list of a connection grants nothing (#997).
- Open pages ask the server for much less. Every tab read the whole Overview, with fourteen
  days of runs, every five seconds to show the numbers in the menu; it now asks for those
  numbers alone (`GET /api/v1/dashboard/counters`). The Overview itself refreshes every
  fifteen seconds (#997).
- Storing the events of a run writes one index less, and four other indexes that repeated
  another one are gone (#997). **Upgrade:** migration 0137 also builds one small index on
  the runs table, which waits for writes to that table. On a very large installation, create
  it before you upgrade:
  `CREATE INDEX CONCURRENTLY executions_mock_done_idx ON executions (org_id, agent_id) WHERE status = 'succeeded' AND harness_kind = 'mock';`
- The Helm value `platform.logFormat` now holds for the launcher and the Kubernetes workers it
  starts. **Upgrade:** with the default `platform.logFormat=json` their logs change from text
  to JSON.
- Counting live workers, which every launch does while others wait, no longer reads every
  launch ever made (#997).
  **Upgrade:** migration 0135 adds two small indexes to `worker_launches`. On a very large
  installation, create `worker_launches_live_idx` by hand with `CONCURRENTLY` first; the
  statement is in the migration.
- The list of worker tokens reads only the tokens it shows instead of every token ever
  issued (#997).
- Lists, live run pages, idle 24/7 agents and API requests ask the database less often. The
  Workers page asks the launcher at most every 10 seconds, and an issue that cannot be
  updated is tried again after a minute instead of every 2 seconds. New indexes serve the
  approval history, a team's runs and the delete of an agent.
- `/metrics` answers without the database's numbers when PostgreSQL does not respond.
- Some fields with a wrong value were answered with 400 and are now answered with 422 and
  the field's path, as other fields are. An unreadable or empty `Idempotency-Key`, labels
  that are not text, and a name or description that is too long are refused instead of
  dropped or stored.
- The way from the demo to real work is easier to follow. The setup steps on **Overview**
  have an optional **Connection** line, a simulated run links to the guide for a real one,
  and guided setup, the agent page and **Add a worker** link to the connection or variable
  set they ask for. The capability lists say what **Commit, push and open pull request**
  needs. Start work, the agent page and three connection hints use plainer words, and
  approving a simulated action no longer says it cannot be undone. The guides have one
  reading order, numbered steps for a real worker on the local stack and a short section for
  a person who was only sent an approval link. The **Issue to pull request** starting point
  of guided setup now grants the combined request when the chosen connection allows it, so
  a new agent can ask for the commit, the push and the request as one review (#672).
- Agent Studio no longer offers **Execution mode**: nothing read it (#88). The Kubernetes
  access check says what it compared and what to do next (#667). The variable set form says
  that an agent can read its variables (#487). A learning proposal shows the avoidable
  calls that were counted, no longer a token figure from fixed constants (#992). The chart
  README starts with the prerequisites and the plain install (#864), and the deployment
  page documents `ORBIT_WORKER_DRAIN_SECONDS` with a chart example (#994).

### Fixed

- A standing duty refuses events from another source and Kubernetes targets whose names or namespaces disagree with its scope (#739).
- Investigations enforce the finding limit at storage and reject evidence from a different Kubernetes path even if the supplied UID matches (#740, #741).
- A source that starts over after a lost cursor no longer carries resources from an unfinished list into the new snapshot (#743).
- Deployment investigation contracts reject writes and unrelated capabilities even if labelled as reads (#750).
- A write whose answer was lost is no longer shown as "Not done". The run, the run lists and
  **Recent decisions** say **An action is not confirmed**, because it may have been applied,
  and a failed write now counts as **An action was not done**. The run page counts what a run
  applied, **Run again** asks first when the run changed something or may have, and an empty
  answer no longer shows as JSON (#989). Runs from before the upgrade keep the marker they
  have. See [An action is not confirmed](docs/guide/troubleshooting.md#an-action-is-not-confirmed).
- **Start work** shows what each agent is for, from its description, and the search there finds
  agents by it (#989).
- A request from a demo (mock) connection says "Simulated, nothing outside ORBIT changes", and
  the question before a decision on a run's page names the action and its target, as the one
  in **Approvals** does (#989).
- The **Approve** and **Reject** dialog gives the focus back to the button that opened it, as
  does every dialog that starts in a field (#989).
- The handbook and the "page does not exist" page no longer scroll sideways on a phone, and
  wide code and tables in the handbook can be scrolled with the keyboard (#989).
- On a phone, the account button's name for assistive technology starts with the initials it
  shows (#989).
- Reloading **Start work** before ORBIT answered and sending the same form again no longer
  starts a second run: the run that already exists opens (#989).
- A team run whose step waits for an approval now says **Waiting for approval** on its page
  and in the list, and links to that step. The step and its request link back to the team
  run. The team page marks agents that can change data or publish (#989).
- A queued run no longer says that a worker is busy when it has a free slot or has stopped:
  workers report how many runs they take, and `GET /api/v1/workers` has `freeSlots`. A
  worker from before this version works as before; the notice then says when it was last
  seen (#989).
- The A2A endpoint serves A2A 1.0 where it said it did (#990). A request with
  `A2A-Version: 1.0` was accepted and answered as 1.0, but only the 0.3 method names
  existed and every answer had the 0.3 shape, so a 1.0 client got "method not found". A
  request is now read and answered in the version it names. 1.0 has `SendMessage`,
  `SendStreamingMessage`, `GetTask`, `CancelTask` and `SubscribeToTask`, and its tasks,
  states, roles, parts and Agent Card have the 1.0 shape. 0.3 answers as before, and its
  card gained a `supportedInterfaces` list that names both versions. `ListTasks` is not
  served. **Upgrade:** a client that sends `A2A-Version: 1.0` with the 0.3 method names
  now gets `-32601`: send the 1.0 names, or send `0.3` or no version. With
  `A2A-Version: 1.0` the Agent Card no longer has `url`, `protocolVersion`,
  `preferredTransport` and `security`; read `supportedInterfaces` and
  `securityRequirements`. See [A2A agents](docs/guide/a2a.md#versions).
- An A2A stream can be followed by a client that keeps to the specification (#991). The
  events of `message/stream` and `tasks/resubscribe` carried the bare task, and the
  Agent Card said `streaming: false`. Each event is now a JSON-RPC response with the id
  of the request, in A2A 0.3 and 1.0: the task once, then a status update when the status
  changes, and the output of a completed run as an artifact update. An error under a
  stream is a JSON-RPC error. The card says `streaming: true`. **Upgrade:** a client that
  read ORBIT's earlier stream has to change: the events no longer have the names `task`
  and `error`, the task is in `result` (1.0: `result.task`), it is sent once and not every
  second, and the last event is a status update (0.3: with `final: true`). Under 1.0,
  `SubscribeToTask` on a task that has ended is answered with `-32004`. See
  [A2A agents](docs/guide/a2a.md#streaming).
- When an operator stops a running polling launch, the API waits for the launcher to confirm termination before revoking its credential. Upgrade the launcher before the API (#994).
- Polling workers keep sending heartbeats and allow active runs to finish for up to eight seconds after a termination signal. Operators can tune the drain window (#994).
- **Access control** in a form shows an error with **Try again** when the current access or
  the license could not be read. It showed "Everyone in the organization", also for a
  private item, and dropped a choice made there (#997).
- The form for something new no longer shows **Save access** and "Saved." before the item
  exists (#997).
- After renaming a custom role, the question before deleting it counts the people who have it.
  It said that nobody did until the page was loaded again (#997).
- **Change access** for several items updates every page that shows them, also the list of
  worker setups. Moving many items to an access team reads each list once in place of once
  per item (#997).
- **People** no longer offers to change your own role, which the API always refuses (#997).
- A model provider in an access team's **Resources** opens that provider, and a worker setup on
  a person's page opens that setup. They opened the lists (#997).
- **Change access** on Worker variables changes only the selected sets that are on screen. Sets
  selected under another filter were changed too (#997).
- **Select all** on Worker variables and on Agent teams shows only to roles that can change
  access. The API refused the others (#997).
- An agent with a schedule such as `@daily`, or with an older schedule that has a seconds
  field, opens on its page and in Agent Studio again. Saving still asks for five fields or
  a nickname the API takes (#997).
- An agent or a team's work source that names a connection you cannot see shows that, and
  you can choose another one or none. The list showed "No connection" while the hidden
  choice was still sent, so saving failed without a way out (#997).
- **Run agent** starts a new run when you change the task after a request that got no answer.
  It could open the earlier run with the old task (#997).
- A default task that is too long says so under its own field in Agent Studio (#997).
- On a phone, the schedule and the task of an agent's trigger can be read. The date of the
  next run left them a few letters of room (#997).
- The agent team form shows what is wrong in **Skills**, **Connections and variables** and
  **Worker and limits**. It counted a problem there and opened the section without saying what it
  was (#997).
- A pending item in a team's queue has **Cancel item** in its "More actions" menu. It could
  only be cancelled once it ran (#997).
- A run no longer starts without a connection of its team, or without the list of what it
  may do, because the database did not answer for a moment. The run goes back to the queue
  or the worker asks again (#997).
- Workers that ask for work at the same moment each get a run of the same agent, up to the
  agent's limit. The second one went away with nothing until its next question (#997).
- **Review change** on a run opens the approval it is about. It opened the top of the list. When
  the request is no longer in the list, the page says so (#997).
- **Approve** and **Reject** show only on requests you may decide. Somebody who may only look at
  the agent, or who started the run while the organization asks for a different approver, reads
  who can. The request stays in the list. The API answers with `canDecide` and
  `needsOtherApprover` (#997).
- Assigned work that waits for its next attempt is queued on time, also while more than 200
  pieces of work run at once or one of them cannot be read (#997).
- A team's run for assigned work no longer says "the work was not delivered" after it
  succeeded. The work's own decision says what was delivered, and the upgrade removes the
  wrong result from earlier runs (#997).
- The list of work no longer comes back empty for a member when a private team's queue made
  the newest records. Who may see a record is decided before the limit (#997).
- The audit log can be filtered on twelve more kinds of actions, among them agent memory,
  artifacts, auto mode, self-learning, responsibilities and model prices. They were recorded
  but missing from the list (#997).
- **Keep running (24/7)**, **Stop 24/7** and **Restart** on an agent show only to people who may
  change that agent. The API refused the others after they confirmed (#997).
- Start work says at once that you cannot add a schedule to an agent you may not change, and
  links to a proposal. It was refused after the whole form was filled in (#997).
- A person's page offers to change access teams only for the teams whose members you may change:
  every team for an Owner or Admin, otherwise the teams you lead (#997).
- Somebody who may only look at an agent, an agent team or a run no longer gets **Run**, **Start
  work**, **Cancel**, **Follow up**, **Run again** or **Stop run** for it, and reads who can
  instead. The API refused them after the click (#997).
- **Propose a change** on an agent or skill shows only to people who may use it, as the API
  asks (#997).
- **Test** on a connection shows to everyone who may use it and whose role manages connections,
  not only to who may change it (#997).
- In the API an agent, agent team, connection, skill and a single execution say with `canUse`
  whether the caller may use them (#997).
- When a change to an agent or skill goes to review and its new access is refused, the page
  says so and stays open. It reported a plain success. When only the access changed, it is
  saved now instead of being dropped (#997).
- Someone who may use an agent or skill but not change it can propose a change to it in the
  web app: **Propose a change** opens the editor, and its history has **Propose restore**.
  The handbook promised this, but the page refused (#997).
- The Changes page says how many proposals there are and loads older ones with **Load older
  changes**. It stopped at 100 without saying so (#997).
- The chart's ingress lets a request of up to 4 MB through, so ORBIT's own limit of 2 MiB
  counts. ingress-nginx stopped at 1 MiB, for example for a large skill (#997).
  **Upgrade:** set `nginx.ingress.kubernetes.io/proxy-body-size` in `ingress.annotations`
  if you raised `platform.bodyLimitBytes` above 4 MB.
- The chart's values and network notes say that `networkPolicy.worker.egressExcept` must
  be changed together with narrower `egressCidrs`. Kubernetes refuses the policy
  otherwise (#997).
- The worker images have no Docker health check any more. It counted its own command line
  and could never fail. Docker shows that the container runs, and the Workers page shows
  whether the worker reports (#997).
- A release waits for every check of its tag. The images, the chart and the release were
  published also when the Helm checks or the secret scan failed, and on a tag the scan
  looked at no commit. It now scans the history of the tag (#997).
- Kubernetes `pods.logs` returns the newest lines of a log that is larger than
  `maxLogBytes`; it returned the oldest of the requested lines. A pod inventory of exactly
  500 containers no longer fails: it is stored as an incomplete inventory (#997).
- An S3 copy that the server answers with 200 and an error in the body is reported as
  failed, with an unknown outcome. An S3 endpoint with a path, a query or a fragment is
  refused when you save the connection or notification; ORBIT dropped that part without
  saying so. What is saved already keeps working as before (#997).
- An Exchange reply to all leaves out the connection's own mailbox, so an agent no longer
  gets its own reply as new mail. The `mail.send` tool now tells the agent how to pass
  attachments (#997).
- The GitHub tool `issues.list` filters on labels such as `kind/bug`, `type: bug` and `c++`.
  It dropped the special characters, so the filter found nothing or was left out (#997).
- GitHub, GitLab and X: a successful answer that cannot be read, such as the login page of a
  proxy, is an error. The agent was told that the list was empty (#997).
- The list tools of GitHub and GitLab take a `page` and answer `more: true` when there can
  be another page of 20. `issues.list` on GitHub no longer counts pull requests as issues
  (#997).
- Deleting a skill or a variable set that something uses names what uses it and stops there.
  The question promised that the users would go on without it, and then the delete was
  refused. When ORBIT could not check the use, it says so (#997).
- A dialog opened from a "More actions" menu gives the keyboard focus back to the button of
  that menu when it closes (#997).
- A dialog opens in the middle of the screen. For a moment it was drawn too far up and to the
  left, and then jumped to its place (#997).
- The documentation was checked against the code and corrected, among others: uninstalling
  the Helm chart deletes the bundled data, why a schedule does not fire, the recipe for a
  local test license, and the one GitLab setup whose delivery ORBIT can verify (#997).
- The API and the worker say so in the log when their `.env` file has a line they cannot
  read. The settings after that line were left out without a word (#997).
- The API pods stay in service while NATS is down. The readiness probe waited for NATS
  longer than Kubernetes waits for the probe, so all pods were taken out of the Service
  after half a minute (#997).
- The API starts while NATS is down and connects when it is back (#997). **Upgrade:** a
  wrong NATS address or credential no longer stops the start. Look for `eventBus` in the
  answer of `/readyz`, or for "could not connect to NATS" in the log.
- The Executions list keeps every run after **Load older**. A run that new ones pushed off the
  newest page disappeared from between the loaded pages (#997).
- The Executions page asks the API for less: a search is repeated once a minute instead of
  every ten seconds, and the names of agent team runs are read only when the page shows
  steps of one, and again only while one of them can still change (#997).
- When **Load older** fails on Team runs, the runs that were loaded stay and the page says
  why (#997).
- The page of a finished run whose history did not load says so and offers **Try again**. It
  said "No events were recorded.", and **Run again** no longer asked whether the run had
  changed something (#997).
- A queued run no longer counts a worker whose setup is disabled or limited to other agents. The
  notice says that the worker does not take runs of this agent (#997).
- The runs of an agent team and the team steps on an agent's page say **Waiting for approval**
  when a run waits for a person. They said "Running" (#997).
- A cancelled run ends in the timeline as "Cancelled" and not as a failure, and a run that was
  started again says in plain words that it is queued (#997).
- The page of a team run that is gone, or that you may not see, stops asking for it again every
  1.5 seconds (#997).
- The Executions page asks only for the agent team runs it shows, without their definition and
  output. It read the 100 newest runs in full, and a step of an older run had no team name.
  `GET /api/v1/team-runs` takes `ids` (up to 100 run ids) and `details=false` for this (#997).
- A Git write of a scheduled or triggered run is checked against the person the run acts
  for, as its credentials are. It was checked against the owner of the agent, so it was
  refused when that person had left or could not use the connection (#997).
- A helper of a native team that has connections of its own can propose a commit, push or
  pull request with them. Every such proposal was refused as "no longer matches" (#997).
- Guided setup keeps what you create and its starting point fixed while the draft is being
  made. Choosing **Skill** in that time put the agent draft in the skill form (#997).
- Guided setup chooses a provider's default model also when the provider has no fetched
  model list (#997).
- Adding a person with a custom role or teams happens as a whole or not at all. When it
  stopped half way, the person existed without them and a second attempt was refused (#997).
- An agent, team, trigger, connection, provider, skill, setup, variable set or tool policy
  belongs to its maker from the start. When the second step failed, nobody but an
  administrator could change or delete it (#997).
- Pi and OpenCode wait for the decision about a built-in tool, such as `bash`, as long as
  the approval window lasts. After about five minutes they stopped waiting, so a later
  approval had no effect (#997).
- OpenCode runs an agent with an ORBIT model provider on the model of that provider. A model
  in the agent's OpenCode harness settings replaced it, as Pi already prevented (#997).
  **Upgrade:** an agent that named another model there on purpose now uses the provider's
  model. Change the model of the agent instead.
- Long-running OpenCode instances show letters such as é whole in the timeline when an event
  arrives in pieces, and count every child session of a run, also past 200 (#997).
- Pi runs count cached input as input tokens: everything in the total that Pi reports and
  that is not output (#997).
- Pi says that the system instructions of an agent are too long to be passed on, instead of
  failing to start (#997).
- The default task of an agent has the same limit as the task of a run, 96 KiB. A longer one
  could be saved but never started (#997). **Upgrade:** shorten a longer default task before
  you save such an agent again.
- Starting a team run with an idempotency key longer than 200 bytes is refused with 422, as
  for an agent. Before, the key was dropped, so a retry started a second run. An A2A
  message id that is too long is refused by its own name (#997).
- **Run again** pressed a second time after a lost connection opens the run the first press
  started, instead of starting another. The page no longer says that nothing was started
  when ORBIT gave no answer. Over the API, both rerun routes take an `Idempotency-Key`
  header (#997).
- A slow identity provider no longer holds up signed-in people. When the cached signing keys
  were older than ten minutes, all their requests waited for the provider, for up to ten
  seconds in every thirty (#997).
- The import dialog no longer shows the check of an older text or mode. When an import stops
  halfway, the lists behind the dialog show what was created, and the message names the choice
  **Create or update** instead of "mode=upsert" (#997).
- The check of an import file (`dryRun=true`) also reports what saving a team or a worker
  setup would refuse: a wrong time limit, schedule, repository, work source or workflow, an
  unknown tool, a wrong number of workers or a wrong variable name. Before, the import
  stopped there after it had already made the documents before it (#997).
- A Kubernetes worker whose setup delivers extra tools is no longer reported as stopped
  while it runs. The finished step that copies the tools was read as the end of the
  worker (#997).
- Stopping a worker says so when its container or Deployment could not be removed, instead
  of reporting it as stopped while it runs on (#997).
- A launcher that cannot reach Docker or start `kubectl` for a moment no longer ends
  healthy workers. They stay live with the read error until the next check (#997).
- The logs of a Docker worker include what it wrote to stderr, so a worker that failed to
  start shows why (#997).
- `ORBIT_LAUNCHER_DOCKER_RETENTION` counts from the end of a single-execution container. A
  run longer than the retention lost its logs and its out-of-memory reason at the next
  launch (#997).
- The launcher and the MCP server finish their open requests and stop on SIGTERM instead of
  being killed after the grace period (#997).
- A worker launch that fails or gets no answer in time leaves nothing running. ORBIT removes
  the container or Deployment the launcher may have created, and keeps trying when that does
  not work at once. With Docker, a missing image is pulled first and the pull goes on after a
  launch has timed out, so the next launch finds it (#997).
  **Upgrade:** what earlier releases left behind is not found. Look once for `orbit-worker-*`
  Deployments and containers without a live launch on the Workers page, and delete them.
- The background check reaches every live worker launch. It stopped at the 200 oldest, and
  asked for all of them at once, which timed out on larger installations (#997).
- The start time of a worker no longer moves with every status check (#997).
- Typing in the search box of Agents, Connections, Skills, Executions or Model providers and
  choosing a filter straight after no longer drops the filter again. The box also follows the
  address: choosing the page again in the sidebar empties it (#997).
- Fast typing in the search box of Model providers no longer loses letters (#997).
- Opening something right after typing in the search box of a list no longer brings you back to
  the list. The text reaches the address as soon as you leave the box (#997).
- A native API or worker (`cargo run`, `make worker-opencode`) reads all of `.env`. An
  unquoted space in `.env.example` made it stop at that line without a message, so the
  worker did not find its token and the API did not see your own `ORBIT_MASTER_KEY` (#997).
  **Upgrade:** your own `.env` still has the old line. Write
  `ORBIT_DEV_USER_NAME="ORBIT Developer"`, and remove the lines `ORBIT_DATABASE_URL`,
  `ORBIT_NATS_URL` and `ORBIT_EVENTS_DRIVER`: they fit the containers only, and Compose
  sets them itself. Credentials that a native API stored before were encrypted with its
  built-in development key. To keep reading them, remove the `ORBIT_MASTER_KEY` line too.
  If it holds the example key, Compose is not affected, because that is its default. A key
  of your own must stay for Compose.
- Compose passes the settings of `.env` for sign-in (`ORBIT_OIDC_*`,
  `ORBIT_ALLOW_API_TOKENS`), the development user (`ORBIT_DEV_USER_*`) and the database
  pool (`ORBIT_DB_*`) to the API, so single sign-on can be set up there. The web app takes
  `ORBIT_WEB_DEV_TOKEN` and uses `ORBIT_DEV_TOKEN` only when that is not set (#997).
  **Upgrade:** check these lines in your `.env`, because Compose ignored them before. If
  you changed `ORBIT_DEV_TOKEN`, remove the line `ORBIT_WEB_DEV_TOKEN` or give it the same
  value.
- In the Compose stack an OpenCode worker without `ORBIT_OPENCODE_AUTH_HOST_PATH` starts
  without a sign-in file. The launcher asked Docker for a path that exists only inside its
  own container, which Docker Desktop refuses. The quick start and `make compose-up` no
  longer create an empty `.orbit-auth-export.json` (#997).
- Lists and pickers read up to 5,000 agents instead of 1,000. Beyond that they say how many
  they show, and no longer call an agent they did not load deleted, hidden or unused (#997).
- A schedule whose agent could not be read says that ORBIT could not check whether the agent
  is active, instead of promising the next run (#997).
- A notification receiver that does not answer no longer holds up the notifications of
  others for minutes. Up to eight are sent at the same time, one at a time per
  notification (#997).
- A notification is tried again when the host name of its receiver does not resolve for a
  moment. It was given up at once (#997).
- Changing the name of a notification, a variable set or a tool policy to one that is in
  use says so, instead of "a storage error occurred" (#997).
- **Link existing** on an agent or agent team page says when the notification stops sending
  for another team, for the agents it has or for every agent. A notification for every agent
  is listed on each agent's page, where linking it would have limited it to that one
  agent (#997).
- The form of an S3 notification names the bucket and marks **Destination** as incomplete only
  while something is missing. It said "no URL" for a complete one (#997).
- The page of an email or S3 notification names its own credential. It said "Webhook URL", and
  without a credential the warning was "No events are chosen" with a link to the wrong part of
  the form (#997).
- After a delivery that ORBIT gave up on, the page says that it tried five times. It said five
  retries (#997).
- The form of an S3 notification says next to **Endpoint** that it takes no path. It accepted one,
  and the save was refused (#997).
- Runs with OpenCode report all their tokens (#997). Cached input and reasoning were left out,
  so a run that reads most of its input from the cache showed only a small part of it.
  **Upgrade:** new runs can show many more tokens than before, and so can the cost of a
  task, which counts cached input at the full input price. Earlier runs are not changed.
- A worker launch no longer shows an error that has passed (#997). A failed status check left
  its message on the launch, also when the next check found the worker running.
- The **Readiness** card of a team no longer calls a worker able to take the work when the
  queue would never give it any: one for another harness, one whose setup is turned off or
  does not serve the team's first agent, or one started for a single run (#997).
- **Readiness** no longer says **Setup needed** for a team that starts its own workers
  (`autoLaunch`) while no worker is online (#997).
- A notification, a GitHub, GitLab or X write by an agent, or a comment or label that ORBIT
  puts on a source issue, now fails when the answer is a 301, 302 or 303 redirect. ORBIT followed the redirect with a read
  and reported the write as done, although nothing was sent (#997). **Upgrade:** when a
  connection's base URL or a webhook URL redirects, for example from `http` to `https`,
  set the final address. Reads still follow such a redirect.
- A list that cannot be refreshed for a moment stays on screen, with a note that it may be out
  of date and a **Try again** button. It was replaced by an error, for example on Approvals,
  Executions, Schedules, Workers and the queue of an agent team (#997).
- A request that failed is no longer shown as "nothing here". The Overview, the runs, versions
  and notifications of an agent, the versions and use of a skill, the edit page of a connection,
  the handbook and "Add people" of an access team say what could not be loaded and offer **Try
  again**. A handbook page is only called "not found" when it does not exist (#997).
- An agent's skill that you cannot see is shown by its slug. It was marked "(missing)" with
  "This skill no longer exists" (#997).
- With more than one API replica, a 24/7 runtime can no longer start a second run next to
  one that has just started (#997).
- A short database failure while ORBIT checks whether a scheduled run, a runtime, a team
  step or assigned work may start no longer counts as a refusal. Before, it could stop a
  runtime, fail a team run or end the work for good (#997).
- A team schedule is skipped, not failed, while the license's daily limit or an agent's
  hourly quota is reached or the harness is not available. Before, five such ticks switched
  the schedule off for good (#997).
- Saving an agent or team whose schedule was switched off by failures no longer starts the
  run it missed at once. The schedule continues with its next time (#997).
- The last run of a schedule stays visible when it was more than 30 days ago (#997).
- The Schedules page shows **Pause** and **Resume** only to who may do it, and says who can resume
  a schedule that somebody else made. Before, the button was there for everyone whose role changes
  schedules and could be refused. A trigger in the API has `canPause` and `canResume` (#997).
- `scripts/deploy.sh` works with an operator-managed Secret that holds a fixed-worker
  token. It reuses tokens only from the Secret that the same Helm release made, and no
  longer passes them on beside `secrets.create: false`, which the chart refuses (#997).
- `scripts/smoke-worker-termination.sh` no longer stops at the check of the launch,
  `scripts/dump-openapi.sh out.json` writes the file where you called it, and the Node
  scripts work in a checkout whose path has a space (#997).
- The weekly package clean-up fails when a request to GitHub fails. It still cleans the
  other packages, and deletes nothing when it cannot read which releases to keep (#997).
- The weekly dependency check also watches the Docker CLI and kubectl of the launcher image, and
  `versions.json` holds their pins. It still reports the others when the Rust release list
  cannot be read (#997).
- With several API replicas, self-learning analyzes a run once. Each replica called the model
  for every run, and could leave a proposal on the Changes page that belonged to nothing
  (#997).
- **Change review** and **Installation default harness** in Settings show an error with
  **Try again** when the setting could not be read. They showed "off" and "No default", and
  the next click stored that (#997).
- Unsaved edits to the sign-in group mappings, the sign-in settings and the auto mode
  settings stay when the page reads the settings again, for example after the network was
  gone for a moment (#997).
- **Reset** in the auto mode settings puts the stored values back. It did nothing when they
  had not changed on the server (#997).
- The result of a connection test on a model provider and in the auto mode settings goes away
  when you change a value it was tested with (#997).
- `ORBIT_DB_AUTO_MIGRATE`, `ORBIT_SEED_DEMO` and `ORBIT_SEED_WORKER_PROFILE` accept
  `True`, `on` and the like. These were read as `false`, so an API could run on a database
  that was not migrated (#997). **Upgrade:** any other value, also an empty one, now stops
  the start with a message; it was read as `false` before.
- `/metrics` of a freshly started API no longer shows
  `orbit_scheduler_triggers_skipped_total` without a `reason`; that series disappeared after
  the first skip (#997).
- When the sign-in page cannot reach the API, it says that the sign-in options could not be
  loaded and offers **Try again**. It showed the text of development mode, "You will be
  signed in as the built-in development user" (#997).
- Uploading files to a skill keeps the edits you make while they are read. They were put back
  to what they were when the upload began (#997).
- Testing a GitHub connection without a base URL checks api.github.com, where its runs go.
  The test said that the base URL was missing and marked the connection as failed (#997).
- A NUL character in a price list, a verdict, a recovery decision or an A2A message is
  refused with a message. It ended in a storage error (500) (#997).
- Importing a `SKILL.md` with a name of more than 120 characters is refused. The skill was
  created and could then not be saved (#997).
- An export fails when the name of a connection, agent, setup or variable set cannot be read.
  The file was written without that reference, and nobody was told (#997).
- The Connections page no longer says that GitLab and Telegram have webhooks: ORBIT receives
  none (#997).
- Times of another year show the year (#997).
- Agent Studio no longer says that Start work can give a schedule its own harness. A schedule
  runs on the harness of the agent or on the default (#997).
- For Claude Code the field **Harness auth secret** of a worker setup suggests a name that Kubernetes
  accepts (#997).
- The text about the team role Manager says that changing who can see a resource also needs a
  role that can change settings (#997).
- The GitHub and GitLab issue guides start one run when an answer got lost and you try again,
  instead of a second one (#997).
- The issue guides make a new reader when the old one is archived, instead of stopping on
  it, and find an existing reader also when there are thousands of agents (#997).
- **Create schedule** on Start work says what is missing when it cannot make the schedule, for
  example a harness. The button seemed to do nothing (#997).
- An agent team with a work source can be saved again. A poll of the source counted as an
  edit, so a form that was open during a poll was refused as changed by someone else (#997).
- Deleting an agent team that a responsibility still uses no longer cancels the team's
  running work before it is refused (#997).
- A code host that does not answer no longer stops the team runs of the whole
  installation. The outcome of a finished run (its queue item, its issue and its delivery
  result) is now handled by a loop of its own, so a queue item can say `running` for a few
  seconds after its run ended. The loop shows up as `team_outcomes` in
  `orbit_background_tick_duration_seconds` (#997).
- A restart of the API while a queue item was being started can no longer give one issue
  two team runs (#997).
- A team run whose start was cut off by a restart of the API is finished after two minutes.
  Before, it stayed `running` for ever and every later tick of the team's schedule was
  skipped as busy (#997).
- Queue items stay `pending` while the license's daily limit or an agent's hourly quota is
  reached, the harness is not available or the storage fails, and the team shows why. Before,
  every poll turned waiting items into `failed` ones that a person had to retry (#997).
- Cancelling a team run closes the approvals its steps wait for, and its queued steps count
  in `orbit_executions_completed_total`. An approval of a run that is being cancelled can no
  longer be decided (#997).
- A short database failure no longer ends the update of an issue with "The run no longer
  exists.". ORBIT tries it again (#997).
- Searching team runs for text with `%` or `_` finds that text, and not every run (#997).
- When a browser leaves a page or drops a search, the web app stops the request in the API as
  well. It kept running until it had an answer. Changes always run to their end (#997).
- After an upgrade, workers that follow the platform version finish their runs before they
  are replaced. Their token was revoked first, so work in progress was lost and later ended
  as `worker_lost`. A worker that waits takes no new runs, so new work of that setup starts
  when its last run has ended (#997).
  **Upgrade:** the release you upgrade from still replaces workers the old way while its
  API pods run. Let running work finish before you start this upgrade; later upgrades do
  not need it.
- A cancelled run whose worker is lost, restarted or stops reporting ends as cancelled
  instead of failed, so assigned work and team queues do not start it again (#997).
- Running work survives a restart of the API or an outage of the database longer than 90
  seconds. ORBIT gives the workers 90 seconds to report again before it ends their runs as
  `worker_lost` (#997).
- A worker that restarts within seconds of taking a run ends that run as `worker_lost` at
  once. It stayed "running" until its timeout (#997).
- The memory of a run is kept when the answer to the worker's final report is lost. The
  repeated report was refused as if the run had another result, or, for a worker started for
  one run, its token no longer worked. That token is now revoked three minutes after the run
  ended (#997).
- Long-running instances: a second run no longer deletes the policy plugin and the
  `opencode.json` that ORBIT wrote when it started the instance, and stopping an idle
  instance no longer deletes the workspace of the instance that takes its place (#997).
- An approval window longer than 30 minutes (`ORBIT_APPROVAL_WAIT_SECONDS` with
  `ORBIT_MAX_APPROVAL_WAIT_SECONDS`) works: the tool bridge, the Claude Code hook and the
  mock script no longer stop waiting after 30 minutes (#997).
- A connector call that is already being carried out is recorded in the run, also when the
  run is cancelled or its harness ends before the answer. The record of a tool call is sent
  again when the control plane does not answer for a moment; it was sent once and lost on
  any error (#997).
- Workspaces no longer fill the disk of a worker: a worker removes what an earlier one left
  when it was killed, a workspace with read-only directories is removed as well, and so is
  the workspace of a run whose runner crashed (#997). A worker cleans up only when no other
  worker uses the same `ORBIT_WORKSPACE_ROOT`. **Upgrade:** an earlier release does not
  tell the others that it uses the directory. Stop such workers before you start a new one
  with the same directory.
- Emptying **Harness auth secret** of a worker setup, or switching it to a harness without
  one, removes the secret. It was reported as saved while the worker kept it (#997).
- A worker setup asks to relaunch its running worker only after a change that needs it: also
  for agents and variables, and no longer for a new name or for no change at all (#997).
- The logs dialog of a worker never shows the logs of the worker opened before it (#997).
- A variable set that uses a connection you cannot see no longer says that the connection was
  removed, that the variable would be empty or that the set needs attention. For the people
  who can see the connection nothing was wrong (#997).
- With several connections of one code host, `gh` and `glab` in a run get the token and the
  host of the same connection. See
  [Command-line tools](docs/guide/cli-tools.md).
- A connection whose status is expired or revoked no longer gives its credential to a run.
- A person can be deactivated when their custom role is gone or no longer licensed.
- A person who was added in advance can sign in through single sign-on when "Create users on
  first sign-in" is off, and their name is taken from the identity provider.
- Saving a sign-in setting keeps team mappings that come from the environment.
- Self-learning and auto mode can be switched off when their provider is disabled or gone.
- The list of API tokens says whose a token is when it is not your own, and when it expired.
- An approval names who started the run only to people who may see that, and an event stream
  ends when its reader loses access.
- Helm chart: the production example lists the external database, NATS and HTTPS targets
  the API must reach through its NetworkPolicy; where the cluster enforces it, the API
  could not connect to its database before. **Upgrade:** with `networkPolicy.enabled` and external services, set
  `networkPolicy.api.extraEgress` to your own addresses.
- Helm chart: a generated launcher token no longer gives each Deployment another Secret
  checksum. Those checksums all changed at the first upgrade, also with the same values,
  and that restarts every pod. A release or
  `fullnameOverride` too long for a Service name is refused before anything is installed.
- `values-offline.example.yaml` and the offline inventory name `launcher-token` as a key
  the platform Secret needs.
- The MCP server marks `executions_start` and `team_runs_start` as not safe to repeat. When
  the answer to a start is unclear, the error names the `idempotencyKey` to retry with.
- A license file that cannot be read is reported as an error, not shown as no license.
  `orbit-license-cli sign` refuses dates that ORBIT cannot read.
- `ORBIT_OIDC_EMAIL_CLAIM=sub` works. A failed request to a host with `dns` or `tls` in its
  name is no longer reported as a DNS or TLS problem.
- A Kubernetes connection that was stored with a blank kubeconfig context or CA certificate
  works: ORBIT reads both as not set.
- A GitHub rate limit that is answered with 403 is waited for, instead of being taken as a
  refusal.
- Resolving a held GitLab item updates the issue. A pull request from a fork with the same
  branch name no longer blocks "nothing exists" for a GitHub item.
- An issue gets its completion when a done label was left by another team, and loses its
  claim label when the item is cancelled just after its run ended.
- A result on GitLab names the error of a run that failed after it had pushed.
- Lost work is taken back however many other pieces are active.
- Exchange: a search for unread or recent mail and a mail with attachments now use the XML
  that the Exchange schema asks for. An error shows the reason Exchange gave. Meeting mails
  are found, and `mail.get` lists attached Outlook items with `kind: "item"`; a forward
  refuses them instead of leaving them out. Control characters in a text no longer make the
  request invalid.
- Exchange: the folder name `archive` is refused with the reason, because Exchange has no
  well-known folder of that name. **Upgrade:** a connection with `archive` in
  `allowedFolders` fails its test; use the EWS folder id of the archive folder instead.
- When a person refused a push or a commit, the agent may ask again after it corrected the
  change. The same change stays refused.
- A tool call with an incomplete or unreadable GitHub repository or GitLab project is
  refused. It no longer goes to the default of the connection.
- The tools, the checkout and the push read the allowlist of a connection in the same way.
  A GitLab project that is allowed by its id can be checked out, pushed to and used for a
  merge request.
- `draft` for a GitLab merge request marks the title with `Draft: `. The person who approves
  sees that title.
- A combined delivery stops before the approval is used when the base branch moved during
  the review. It also stops when there is nothing to deliver.
- The confirmation of a push, pull request or merge request is stored again when the control
  plane does not answer for a moment. The write itself is never repeated.
- After a push, pull request or merge request without a confirmation, the agent is told that
  the run makes no further one. Nobody is asked to review a write that would be refused.
- A failed run shows the end of what the harness printed, where the reason is, and not the
  first warnings.
- Pi sends the extra headers of a model provider. ORBIT passes their values in the
  environment and does not write them to a file.
- An `allowedTools` entry for Claude Code that reads as a command line flag is reported when
  the agent is saved, not when it runs.
- An export keeps text that mentions a URL, a Kubernetes connection's public certificate and
  tool rules whose tool name looks like a credential. It leaves out triggers of agents that
  the caller may not see.
- A dry run of an import refuses what the import would refuse, reports a connection id it
  cannot resolve and an error in a Markdown header.
- An agent that is imported together with its trigger runs its schedule once.
- A skill imported from a file keeps its name and description, and an update from its own
  export keeps its other files. A second `SKILL.md` among a skill's files is refused.
- The OpenCode import says what happens with a model name that has no provider.
- A stop that waits for Kubernetes pods no longer holds one of the launcher's `kubectl`
  slots, so other launches and status reads go on. A stop also deletes the Secret with the
  worker's environment when Kubernetes would not.
- `./scripts/start-local.py` issues a worker token when `.env` has an empty
  `ORBIT_WORKER_TOKEN` line, and finds the demo agent when more than 25 newer agents exist.
- `node scripts/offline-bundle.mjs import --dry-run` prints the site values and writes no
  file.
- A notification for failed runs is also sent for a run that reached its time limit; a
  webhook receives `execution.timed_out`.
- A notification shortens a long task, and Slack no longer reads a run's text as a mention
  or a link.
- A mail server that does not answer holds back only its own notifications, and two API
  replicas no longer send to one notification at the same time.
- A scheduled team run works on the team's repositories and branch, and a run from the team
  queue uses the team's base branch.
- Changing a schedule that a person paused leaves it paused. A schedule that can never fire
  is refused.
- A workflow stops when the worker of a step is lost, also when the step has a "failed"
  line. **Upgrade:** a workflow run that already went on past such a step ends as failed.
- A lost harness session of a 24/7 agent is replaced by a new one, instead of failing five
  times and stopping the agent. A restart is no longer undone by the check that ran at the
  same moment.
- Disabling a worker setup lets its runs finish, and a setup with a live worker cannot be
  deleted. A worker launch that a person restored stays restored.
- A worker that was started for one run no longer makes waiting runs of other agents count
  against their limit.
- A run that the platform ends shows "An action was not done" when an action was refused.
- "Run again" copies only what a person may set.
- Checking out several large repositories is no longer ended as "worker did not start".
- A connection that cannot work is refused when it is saved, with the missing fields and
  unknown scopes named. A GitHub connection without a token passes its test.
  **Upgrade:** a GitLab connection needs `baseUrl`, also for gitlab.com
  (`https://gitlab.com/api/v4`). One that was stored without it keeps running and asks for
  the address at its next save.
- Provider settings that look like a credential are refused and not returned.
- A completion policy, a tool rule, a workflow outcome, a group id and an output limit that
  could never work are refused when they are saved.
- Guided setup keeps every part of the model's answer, and does not cut a rule at a comma.
- Renaming a provider reaches teams when its name has a quote or a backslash. An archived
  agent does not hold back the delete of its provider.
- A connection or provider test that was running during a save does not count for the new
  settings.
- Editing a worker setup or a team is no longer refused because of a connection that was
  already attached.
- A native team without a harness is refused when the organization default cannot run it.
- Agents created at the same time with the same name are both created.
- People no longer offers **Change role** and **Deactivate** for a person whose role has
  permissions that you do not have; the API refused them. The text about the visibility
  Private names the Managers of the owning access team, and says that with strict team
  isolation every member of that team sees the resource.
- Single sign-on on an address without HTTPS says that it needs HTTPS, instead of failing
  with a browser error.
- A tool policy on the page of an access team opens Settings → Tool policies instead of Workers.
- Forms keep what you did not change and say what is wrong. An email notification keeps its
  Reply-To address on save. A connection with an empty address, a copied variable without a
  value and a variable without a name show the problem before the save. Changing the
  connector clears the typed credential, and a worker setup that leaves Kubernetes goes back
  to one replica. A refused save opens the section with the problem, and the focus goes to
  the field that is marked as wrong, or else into that section.
- The team, worker setup and notification forms say that a list is loading or could not be
  loaded, instead of "none yet". The self-learning and auto mode settings show the stored
  provider when it is disabled or deleted.
- Lists and pickers in the web app read up to 5,000 items instead of the first 500, so a
  person or connection further down no longer looks as if it does not exist. An agent and an agent team show how many runs there are and give a way to
  the older ones.
- The Changes page keeps its status filter in the address, Worker variables has one button
  that clears every filter, and Notifications shows access only for one known target.
- A connection that needs no credential is no longer marked as one without a credential. A
  rename, an approved change or a restored version shows in the lists at once.
- The page of a run that ends while you watch it keeps its last events, and starting work
  with an agent team no longer offers a placement, which never had an effect for a team.
- An agent on Claude Code is told which skills it has and where their files are.
- An agent sees the description and head commit of a GitLab merge request, and is told when
  a project has no pipeline.
- Telemetry and inventory tools accept `null` for an optional field.
- Each repository of a run is reported as soon as its checkout is done.
- A run with baseline checks that reaches its time limit names the configured limit.
- A worker that shuts down stops its harness instances at the same time and reports its
  open runs meanwhile.
- The handbook no longer says that loopback addresses are always refused, that a tool
  policy can permit a post on X below level 4, that Kubernetes connections feed CLI
  tokens or that an agent stores its harness. The run dialog, Start work and Agent Studio
  call the fallback harness the **installation default**, as Settings does. Opening a
  section of Agent Studio or Team Studio no longer moves the focus to a field that is
  switched off. The deployment page lists `ORBIT_WORKER_TOKEN_TTL_DAYS`,
  `ORBIT_LAUNCHER_DOCKER_RETENTION` and `ORBIT_CURL_BIN`.
- An import whose text has a word in asterisks after a colon, a comma or a dash, such as
  `Use the tools, *never* guess.`, is no longer refused as "YAML anchors and aliases".

### Security

- The access chosen for a new agent, skill, connection, model provider, worker setup,
  worker variable set or Agent Team is saved with the item, in one request (#1021). The
  web app created the item first and set its access with a second request, so an item
  meant to be private was visible to the organization for a moment, and stayed so when
  the second request failed. The create requests take `visibility` and `ownerTeamId` as
  query parameters, under the rules of the sharing endpoint; the sharing endpoint now
  answers a team that does not exist like one the caller is not in. Without the
  parameters nothing changes. See
  [access of a new item](docs/guide/access-teams.md#access-of-a-new-item).
- Sign-in settings saved without an issuer are shown as they are in effect (#1022). With
  OIDC configured in the environment and a saved row without an issuer, as older releases
  could store one, **Settings → Sign-in**, **Access → Policy** and
  `GET /api/v1/settings/oidc` showed the saved values, for example "require a mapped group"
  as on, while sign-in used the environment's. They now show what sign-in uses, and a save
  from there stores the issuer with it and applies at the next start. A saved
  `requireMappedGroup: true` counts without an issuer when a group or team mapping saved
  with it is in effect. **Upgrade:** if you configure OIDC in the environment, open
  **Access → Policy** after the upgrade and check "require a mapped group", the mappings and
  the default role: values that were shown before and are gone now were never in effect.
  The API logs a warning at its start when a saved requirement is not in effect. See
  [the OIDC guide](docs/development/oidc.md#configure-from-the-ui).
- A helper of a native Agent Team keeps its own autonomy when that is stricter than the
  first agent's (#1023). Helpers ran at the first agent's level and approval mode, so an
  agent at level 1 could write as the helper of an agent at level 4. Every call of a
  helper, with its own tools and with connector tools, is now decided with the stricter
  of the two. The first agent keeps its level, and a helper can no longer start a helper.
  **Upgrade:** upgrade the API and the workers together; an older one of the two keeps the
  old behaviour. In a native team whose helpers are stricter than its first agent, those
  helpers are now refused or wait for an approval where they were not before. To keep the
  old result, raise the helper's own level or give the team a fixed level. See
  [Agent Teams](docs/guide/agent-teams.md#team-autonomy).
- Attaching a connection or a set of worker variables to an Agent Team takes use access to
  it (#1024). View access was enough, so somebody who could only see a connection, for
  example a viewer of the access team that owns it, could attach it to a team that
  somebody with more access then ran. The connection of a work source and model providers
  already asked for use. What a team already has stays. **Upgrade:** check the connections
  of teams that people with less access have edited. See
  [Agent Teams](docs/guide/agent-teams.md#team-connections-and-worker-variable-sets).
- `ORBIT_OUTBOUND_ALLOW_PRIVATE` accepts every usual spelling of a boolean, `off` included.
  **Upgrade:** a value that is not a boolean now blocks private addresses and logs a
  warning; before, it allowed them.
- OIDC sign-in refuses a token before the time in its `nbf` claim, with the same allowed
  clock difference as for `exp`.
- The launcher admission policy refuses a worker pod that mounts a registry Secret
  (`imagePullSecrets`, `launcher.imagePullSecret`) as a volume, also when a broad
  `launcher.authSecrets` pattern matches its name. **Upgrade:** a platform team that
  installs these policies itself applies them again.
- An access team that still owns resources can no longer be deleted, whatever the visibility
  of those resources.
  **Upgrade:** give the resources another owning team, or delete them, before you delete the
  team. The refusal says how many of each kind there are.
- The approval card of a GitLab issue action shows the issue number and what happens to the
  issue: closing or reopening it, its labels, assignees and description. For both code hosts
  it also shows a new or cleared description, and says when a call names no repository, so
  the connection's default is used.
- **Change access** on a selection changes only what you choose; the owning team and the
  visibility can each be left unchanged.
  **Upgrade:** if you used it to move private or team items to an access team, check who
  can see them.
- A `deny` or `require_approval` tool rule with `pathGlob` now also applies to the paths
  inside a shell command. **Upgrade:** such a rule for `bash` applies to more commands than
  before; that includes a command with a `~` path when the rule has an absolute path, as for
  other tools. See [Tool policies](docs/guide/tool-policies.md).
- The Compose stack now passes `ORBIT_OUTBOUND_MODE`, `ORBIT_OUTBOUND_ALLOW_PRIVATE` and
  `ORBIT_OUTBOUND_ALLOWED_HOSTS` from `.env` to the API, the launcher and the workers.
  **Upgrade:** if your `.env` sets one of them, it now takes effect: list the internal hosts
  that your connections, providers and agents need.
- When an agent's OpenCode settings name a `workspaceSubdir`, the worker now also removes the
  plugins, tools, agents and settings that a repository ships in that directory and its
  parents, as it already did at the top of the repository. `repo.commit`, reviews and
  completion checks leave ORBIT's own files in that directory out. **Upgrade:** an agent
  that relied on a repository's OpenCode plugins or agents in such a directory no longer
  gets them; bring them in through the agent's own settings.
- The documentation of helper connectors in a native team (`nativeSubagentConnections`), and
  Team Studio when you turn them on, now say what was verified: OpenCode 2.4.3 loads the
  rules that keep each helper to its own connections, but this was not tested with the 2.3.0
  in the worker images. **Upgrade:** until it is, do not bind a connection in such a team
  that one of its agents must not use.
- What a person reads before they approve shows characters that cannot be seen or that change
  the direction of the text as `⟨U+202E⟩`. This holds for the whole approval card (title,
  comment, commit message, task, full arguments), the review of a Git change, proposed
  changes to agents and skills, and self-learning proposals.
- An import looks up agents, teams and variable sets by name only among those you may see.
- Archived agents no longer count when an import looks for an agent by its name.
  **Upgrade:** if a name belongs to several agents or teams that you may see, an import that
  refers to it, or that would update one of several you manage, now says so and writes
  nothing. Before, the oldest was taken. Rename the others, or archive them.
- The launcher's admission policies now allow a worker pod only `emptyDir` and allowed
  Secret volumes, require the labels of a launched worker, and always refuse the metrics
  token and ingress TLS Secrets.
  **Upgrade:** when your platform team installs the policies
  (`launcher.admissionPolicy.preinstalled=true`), let them apply the policies of this
  version first. The launcher checks the new rules before it starts and does not start
  without them.
- `repo.commit` and completion checks also refuse a repository inside the workspace (a
  submodule, at any depth) whose own Git configuration can run programs, as they already
  did for the workspace itself. **Upgrade:** a commit that now fails with "refusing to run
  git: repository config defines ..." names the setting. Remove it from that nested
  repository, for example a filter that `git lfs install --local` wrote.
- Turning a notification off or on in the web app keeps the agents it is for.
  **Upgrade:** open **Notifications** and look for one that says "Every agent" but was made
  for some; choose its agents again under **Edit**.
- ORBIT writes its own tool permissions for OpenCode whatever a repository's `opencode.json`
  holds under `permission` and `tools`.
- The [outbound network policy](docs/guide/providers.md#outbound-network-policy) holds
  whatever a private CA bundle contains. A certificate that cannot be read is left out with a
  warning in the log. **Upgrade:** if the log says "failed to build HTTP client with custom
  CAs", your bundle holds such a certificate; remove it.
- Requests with a credential follow a redirect only to the same host and port, or from `http`
  to `https` on that host. **Upgrade:** when a GitLab, a model provider or another server
  redirects to `http` or to another port, set its final address as the base URL. The GitLab
  behind a TLS proxy needs an `https` external URL.
- Four more addresses of cloud metadata and platform services are never reachable through
  a configured URL: `169.254.170.23`, `168.63.129.16`, `fd00:ec2::23` and `fd20:ce::254`.
- The chart's `outbound.allowPrivate` and `outbound.allowedHosts` now hold in the API, the
  launcher and every worker, in each `outbound.mode`. A worker with
  `ORBIT_EXECUTION_DRIVER=docker` also hands the three `ORBIT_OUTBOUND_*` settings to the
  containers it starts.
  **Upgrade:** with `outbound.allowPrivate=false`, list the internal hosts that agents need
  (GitLab, Kubernetes, object storage) in `outbound.allowedHosts`. A worker setup that sets
  an `ORBIT_OUTBOUND_*` variable itself no longer starts: remove it there and set it on the
  launcher.
- Deleting an agent keeps the organization-wide notifications, which send the results of
  every agent. **Upgrade:** if such a notification disappeared after an agent was deleted,
  create it again: it cannot be restored.
- A notification for several agents or a team is written with its targets at once.
- The delivery history of a notification for several agents names a run, its task and its
  agent only to people who may see that run. A notification whose agents you may not see is
  not found.
- `PATCH /api/v1/outputs/{id}` with `"agentId": null` keeps the agents of a notification.
  **Upgrade:** a script that means every agent sends `"agentIds": []`
  ([notifications](docs/guide/outputs.md#create-via-api)).
- Adding a person with access teams now needs the same right as adding somebody to a team that
  exists: Manager of that team, or Owner or Admin.
  **Upgrade:** somebody with a custom role that only has `members:write` adds the person
  without teams, and a Manager of the team adds them to it.
- `repo.push` runs in a repository of its own and uses only the connection's address.
  `repo.checkout` and `repo.push` use the token only for the host and port of the
  connection's clone URL. **Upgrade:** when your Git server redirects to another host name
  or port, set the connection's `cloneBaseUrl` to the final address; such a checkout or
  push now fails with "the connection's credential is only for ...". If agents with
  `repo.push` worked on repositories you do not trust, replace the tokens of those
  connections.
- The API reads at most 8 MiB of an answer of a model provider, a code host or a
  notification target, as the worker already did. A larger answer is an error that names the
  limit.
- An agent's page and the dashboard show runs only to somebody who may read runs
  (`executions:read`), and an agent's page shows only the triggers you may see.
- Who started a run is shown only to somebody who may see the people of the organization
  (`members:read`), now also in the live view of a run, on an agent's page, on the dashboard and
  in the input of the run.
- The readiness of a team's queue names a worker setup, and what its worker can reach, only to
  people who may see that setup. The reason why a worker does not fit is still shown.
- Removing the group mappings, or the option to update roles at every sign-in, under
  [Settings](docs/development/oidc.md#configure-from-the-ui) now also works when
  `ORBIT_OIDC_GROUP_ROLES`, `ORBIT_OIDC_TEAM_GROUPS` or `ORBIT_OIDC_SYNC_ROLES` is set.
  **Upgrade:** a mapping that you removed before this release is shown again, as it is still in
  effect: check **Access → Policy** and remove it once more. Nothing that was in
  effect is taken away by the upgrade.
- An API that cannot read the saved sign-in settings when it starts now stops with an error, so
  that it is started again. **Upgrade:** saved settings that are not valid are now reported as
  an error in the log.
- The sign-in form saves only the fields that you changed. **Upgrade:** reload pages that were
  open during the upgrade.
- Sign-in with OIDC needs an audience (`aud`) in the token. **Upgrade:** signing in through
  the web app is not affected. A script or service that calls the API with an access token
  needs `aud` to hold `ORBIT_OIDC_AUDIENCE`; in Keycloak, add an audience mapper to the
  client.
- `email_verified` in a sign-in token counts only for the address in the `email` claim.
  **Upgrade:** with another `ORBIT_OIDC_EMAIL_CLAIM`, an invited person whose claim differs
  from their email address gets a 403 at the first sign-in. If people cannot change that claim
  themselves at your provider, set `ORBIT_OIDC_REQUIRE_VERIFIED_EMAIL=false`. People who signed
  in before are not affected. See [Linking by email](docs/development/oidc.md#linking-by-email).
- The start of a team run refuses the `Idempotency-Key` prefixes that ORBIT uses for its own
  runs: `team:`, `trigger:`, `runtime:` and `rerun:`, and `work:` as before.
  **Upgrade:** a script that starts team runs with a key of that form must use another one.
- An agent team that names a model provider needs the right to use that provider from whoever
  adds it, as an agent does. A provider that the team already names does not stop another
  change.
- A connection that you may not see is reported like one that does not exist when you save an
  agent team.
- A native team that fixes only a level now runs with the strictest approval mode of its
  agents. **Upgrade:** such a team can ask for more approvals than before, and an approval
  override given at the start does not take them away. Set the approval mode on the team to
  choose it.
- A team with a fixed autonomy level and no approval mode keeps the approvals it was saved
  with, also when an agent in it gets another approval mode later.
  **Upgrade:** if a team step now logs "team autonomy limited for agent", let someone who
  can manage that agent save the team again.
- The approval rules ORBIT suggests for `kubectl`, `helm` and `tofu` also match when another
  command, `sudo` or a variable comes first (`cd deploy && kubectl delete ...`), and the
  `kubectl` rule now covers `run`, `exec`, `label`, `annotate`, `taint`, `set`, `cp`,
  `expose`, `autoscale` and `uncordon`. **Upgrade:** rules you saved earlier keep the old
  pattern. Open the worker setup, add the rule it suggests, and delete the old one.
- Whoever may not see a resource may not use it either, also in work that ORBIT starts on
  their behalf.
  **Upgrade:** this matters only without
  [strict team isolation](docs/guide/access-teams.md#strict-team-isolation): a schedule or a
  team run of a member stops with a refusal when it uses a *private* resource that another
  member owns under the same access team. Share it with the team, or make its owner the owner
  of the schedule.
- A new worker setup gets the access chosen for it.
  **Upgrade:** check **Access control** of setups that were made for a team or for one person.
- A new agent, skill, connection, model provider, environment or agent team also keeps the
  access chosen for it when you leave the form while it is being created. **Upgrade:** check
  **Access** of items that were created as **Private** or **Team**.
- A variable that a worker setup takes from a connection or a stored secret is now accepted
  only from somebody who may use that connection or secret, as in a variable set. A variable
  that the setup already has does not stop another change to it.
- Saving a worker setup with a value for one of the `ORBIT_OUTBOUND_*` variables is refused.
  Such a setup would not start: they are set on the launcher.
- YAML anchors and aliases in an import or a kubeconfig are refused wherever they stand.

## [0.46.0] - 2026-12-24

### Added

- A long-lived Kubernetes worker setup can run a fixed number of worker pods
  (`replicas`, 1–20; Workers editor field). Each pod gets its own worker id from its
  pod name, all replicas share the launch token, one unhealthy pod no longer fails healthy
  replicas, and the `workers` licence limit counts every replica. Docker/local setups and
  single-execution Jobs stay at one worker. Autoscaling is not included (#947).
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
- **Executions → Schedules** lists every schedule with its next run, and can pause and resume
  one. Saving an agent or team no longer resumes a schedule a person paused (#966).
- Executions filter by text, period and **Queued** (`q`, `since`, `until` and `waiting` on
  `GET /api/v1/executions`). The audit log filters by person and period (`actor`, `since`,
  `until`) (#966).
- A run shows who started it and which agent version it used. Audit entries name the agent,
  action and connection and link to the run (#966).
- A notification can announce a waiting approval (event `approval_requested`, **Waits for
  approval**). Deciding stays in ORBIT (#966).
- The time one approval request stays open can be set with `ORBIT_APPROVAL_WAIT_SECONDS`
  (Helm `approvalWaitSeconds`, default 900). `ORBIT_MAX_APPROVAL_WAIT_SECONDS` still caps the
  total per run (#966).
- The approval card shows the task, who or what started the run and the agent version (#966).
- A run says "An action was not done" when an action it asked for was refused, rejected or not
  answered in time (`actionNotDone`). Runs that ended before the upgrade do not show it (#966).
- The setup steps on the Overview lead to a run on a real harness: worker, model, agent, run.
  They name a worker setup that exists already, are finished by a run that succeeded and not
  by a simulated or queued one, link back from every page they open, and can be hidden (#977).
- Guided setup asks for the model the agent runs on, and the Overview names the agents that
  need attention (#977).
- `GET /api/v1/dashboard` says whether a real and a simulated run have succeeded, and an
  agent's last run says whether it waits for approval (#977).
- Native OpenCode agent teams can give each helper agent its own connector bindings
  (`nativeSubagentConnections` on the team). Bindings of a connector used by more than one
  agent need a unique `alias`; tool names carry it (`kubernetes_prod_pods_list`), the broker
  serves multiple bindings of one connector type, and the primary and helper agents only
  see their own tools plus shared team connections. Off by default; helper connectors that
  were ignored before are now refused until the team opts in (#982, ADR 0033).

### Changed

- An agent, a skill and a connection tell the caller whether they may change it
  (`canManage` on `GET /api/v1/agents/{id}`, `GET /api/v1/skills/{id}` and the connection
  list), and the web app no longer offers Edit, Pause, Archive, Delete, memory changes,
  version restore or A2A publishing on an item the platform would refuse (#950 U7). Who
  may change what is unchanged.
- A run that waits for a person says so to every role that can read it
  (`waitingForApproval` on the executions list, on one execution and on the Overview's
  recent runs). People who cannot decide approvals now see "Waiting for approval" in the
  list too. The flag says nothing about the action (#950).
- Each worker in `GET /api/v1/workers` says which agents' runs it takes (`agentScope`:
  `all`, `selected` or `none`), also for a worker whose worker setup the caller cannot
  see. It names no agent (#950).
- The Repository field in Start work and in the team Run dialog appears only when the
  agent, or a member of the team, has a GitHub or GitLab connection, or when the field
  already holds a value. "Read a GitHub issue" and "Read a GitLab issue" appear only when
  a connection of that kind exists (#950).
- A run that no online worker can take no longer keeps its agent from starting another. At most 10 such runs may wait per agent, a schedule does not add to its own waiting run, and when a worker comes online the agent still runs only as many at a time as its limit allows ([ADR 0032](docs/decisions/0032-runs-without-a-worker.md)).
- An error message stays on screen until you close it.
- An address ORBIT may not connect to is explained in plain words, without a setting name. The handbook names the settings.
- The Harnesses page says first which harnesses are ready here; technical details open on request.
- A follow-up run always links to the run it continues, also when the harness starts a new session. The API takes `continues` when starting an execution and keeps it as `input.continues`.
- The menu has seven entries instead of seventeen: Overview, Executions, Review, Agents,
  Connections, Settings and Documentation. The other pages are tabs of these, at the same
  addresses. **Review** holds Approvals and Changes with one count, and shows only to people
  who can decide. **Settings** holds Workers (with Harnesses and Worker variables), Access,
  the settings themselves and the audit log, and carries a mark when no worker is online.
  It opens on Workers for people who manage them and on General for everyone else.
  Search still finds every page by its own name (#966).
- Sign-in and License and installation are pages of their own (`/settings/sign-in`,
  `/settings/installation`). Old `/settings#…` links lead there (#966).
- The page of an agent or skill lists the proposed changes that wait for review, so people
  without Review find them there (#966).
- The Overview has one setup checklist instead of two: worker, model, agent, first run. **Add a
  worker** opens the dialog directly. The list goes away when all is in place and comes back
  when no worker is online (#966).
- Guided setup offers a schedule when the description says how often, and leaves those words
  out of the name (#966).
- A waiting run on the mock harness says that it will be simulated (#966).
- Start work asks who and what on one screen, with search. When, where and what follows are
  under **More options**, which shows the current choices (#966).
- `runningExecutions` in `GET /api/v1/dashboard/summary` counts only runs at work. Queued and
  waiting runs are in the new `queuedExecutions` and `waitingExecutions`. The Overview and the
  menu show them apart, and each Overview number opens the list of the same runs (#966).
- Pausing an agent says what stops and what goes on, and a paused agent no longer says "Ready
  to run" (#966).
- The harness is asked once. Adding a worker also makes its harness the default when there is
  none or only the mock one, with a checkbox to not do so. Start work and the Run dialog pick
  the only harness, agent or team there is, and ask for a harness on the form itself when a
  choice is left (#977).
- "Create and show the command" shows the command at once and says when the worker connects.
  A worker setup that exists already is offered instead of a second one (#977).
- A queued run and a new agent say what they need once, with one main button. On a phone,
  Approve and Reject stay in reach. Capability groups are named "Change data" and "Publish or
  send"; what needs approval has not changed (#977).
- Messages of the API and the launcher say "worker setup" instead of "worker profile".
  Addresses, fields and settings keep their names (#977).
- The launcher reports worker status in namespaces where it may read Deployments by name
  but not list workloads, instead of leaving every worker at `starting`. See
  [Without permission to list](docs/development/kubernetes-launcher.md#without-permission-to-list).
- The per-launch worker Secret is immutable. The launcher never updated it.
- The launcher image builds for `linux/arm64` with native `kubectl` and Docker CLI
  binaries. Published images remain `linux/amd64`.
- The deployment helpers no longer default to one maintainer cluster.
  `scripts/build-images.sh`, `scripts/push-images.sh` and `make images`/`push` need
  `REGISTRY`, and their `TAG` defaults to the chart `appVersion` instead of `0.1.0`.
  `scripts/deploy.sh` and `make deploy` need `KUBE_CONTEXT`, plus `REGISTRY` and
  `INGRESS_HOST` with the default `values.yaml`; they stop before contacting the cluster
  when one is missing. **Upgrade:** set these variables explicitly where you relied on the
  old defaults.
- `scripts/deploy.sh` takes `INGRESS_SCHEME` (`http` or `https`, default `http`) for the
  CORS origin and public base URL it derives from `INGRESS_HOST`, reads the release Secret
  under the chart's name for any `RELEASE` (`SECRET_NAME` overrides it) and sets
  `launcher.tools.tag` with the other image tags.
- An API token's last use is recorded at most once a minute, as a worker token's
  already was, instead of with a database write on every request.
- Migration `0127_worker_token_indexes.sql` indexes live worker tokens and the
  launch of each token. The pass that revokes the tokens of finished
  single-execution workers no longer reads every token and launch every 15 seconds.
- Migration `0129_audit_and_schedule_indexes.sql` indexes audit entries by action and
  settled schedule occurrences by finish time, for the audit action counts and the
  occurrence prune. Finding the runs of a team queue item uses its index, and task
  measures read only the runs and audit entries of tasks active in the window.
- The Kubernetes list tools show agents their `limit` (page size, 1 to 500) and
  `continue` (the token returned by the previous page) arguments.

### Removed

- The fixed worker Deployment no longer sets `ORBIT_OIDC_ISSUER` and `ORBIT_OIDC_AUDIENCE`,
  and the host worker scripts no longer export `ORBIT_DATABASE_URL`, `ORBIT_NATS_URL` or
  the development `ORBIT_MASTER_KEY`. The worker never read them; it talks only to the API.

### Fixed

- Self-learning counts what a run did (#820). Calls with different arguments are no longer
  duplicates on OpenCode and Claude Code, a granted approval is no longer a detour, failed
  Claude Code calls are counted, and a call to an ORBIT tool counts once.
- Self-learning proposes less and does not repeat itself (#820): the minimum tool calls and
  tokens are a floor instead of a reason to propose, a large run alone is no reason either,
  advice that was applied or rejected is not proposed again, and an open proposal expires
  when its agent or skill moves on. The advice no longer quotes one run's counts.
- Self-learning considers an agent's own skills, and only the skills a run opened (#820).
- The timeline marks a failed Claude Code tool call as an error (#820).
- Two API replicas that start on a fresh database at once no longer both seed the demo
  data (#950).
- "Remove demo data" is offered only to a role with all three permissions the platform
  asks for (#950).
- The worker commands warn when an `https` address on this machine is rewritten to
  `host.docker.internal`, where its certificate does not match (#950).
- The line "A … worker is online" no longer counts a worker whose worker setup is limited
  to other agents (#950).
- When ORBIT starts a worker for a run that may run anywhere, it does so where the launcher
  can start workers. On Kubernetes it tried Docker, so the worker never started and the run
  kept waiting (#950).
- ORBIT can set up a worker for a second agent on the same harness. The setup's name was
  already taken, so the run kept waiting (#950).
- A worker launch no longer turns to Stopped when its status is read while the launcher is
  still creating the worker. The worker then ran on without a launch to stop it by. Stopping
  a launch at that moment now removes the worker too (#950).
- **Add a worker** and the seeded worker setup start from where the launcher can start
  workers, so on Compose that is Docker and no longer Kubernetes. The API reads it from
  `ORBIT_LAUNCHER_TARGET` and reports it as `launcherTarget` in `GET /api/v1/meta`. When a
  worker cannot start, the dialog says why in one sentence (#950).
- A stopped worker shows as offline at once, and no longer as live and started by hand for a
  minute. A team's readiness no longer counts it as a worker that can take the work (#950).
- Closing search returns focus to where it was. The Overview figures and the team rows in
  Executions work with a keyboard and a screen reader, and filter counts have enough
  contrast (#966).
- Access, agent team, change, skill, Auto mode, Self-learning and documentation pages have
  their own browser title. Search finds Your account, API tokens and Schedules (#966).
- People, Access teams, API tokens, the audit log and the team queue offer **Try again** when
  they cannot be loaded (#950).
- The browser tab no longer keeps the name of the previous section after you leave the page of
  an agent, run or connection for another part of the app (#966).
- The connection page, the agent form and the handbook no longer say that ORBIT refuses what a
  connection does not list. A connection's capabilities say what it is meant for; the agent's
  own capabilities, autonomy level and approvals are what is enforced (#966).
- Your own proposed change no longer counts as waiting for you when a different reviewer is
  required, and its page says why you cannot approve it (#966).
- An error message leaves with the page it was about, and a form that marks what to fix no
  longer raises a lasting message over it (#977).
- The Agents list says "Waiting for approval" for a run that waits, and counts its agent under
  "Needs attention" (#977).
- Schedules accept only standard five-field cron expressions (or nicknames such as
  `@daily`); a six- or seven-field expression with seconds, such as `* * * * * *`, was
  accepted through the API and import and then started a run on every scheduler tick.
  **Upgrade:** a trigger, team or responsibility already saved with a seconds field
  keeps running, but at most once a minute; edit it to five fields (saving a team or
  an agent that still has one is refused until then).
- An agent whose stored definition has a legacy `harness` without `config` opens again
  in the web app; it used to show "This agent's configuration cannot be shown".
- Connector manifests name OAuth 2 authentication `oauth2`, as clients send it; it was
  serialized as `o_auth2` and a manifest that said `oauth2` did not parse. The old
  spelling is still read.
- Worker profile CPU and memory sizes follow the Kubernetes quantity grammar: `512k`,
  `1.5Gi`, `1Pi` and `1e3` are accepted, `512K` (which Kubernetes refuses) is not, and a
  CPU size below a millicore rounds up to `1m` instead of becoming `0`, which Docker
  reads as no limit. **Upgrade:** save a worker profile again with a valid size if it
  stores one that is no longer accepted, such as `512K`.
- A schedule trigger's task (20,000) and a harness provider name (120) are limited in
  characters, as the messages and the web form say, not in bytes, so non-ASCII text
  the form accepts is no longer refused by the API.
- A skill imported without a slug gets one derived the same way everywhere, at most 48
  characters long; a long skill name produced a slug that the import then refused.
- Claude Code cannot take an ORBIT (platform) provider, but an agent with platform
  model management ran on it anyway with the Claude Code CLI's default model, without
  saying so. Such a run is now refused with a validation error on
  `spec.model.management`, and so is saving an agent that pins Claude Code as its
  harness with a platform model. Agents that pin no harness still save.
  **Upgrade:** agents that pin Claude Code with an ORBIT provider model now fail when
  they run and when they are saved, and runs of any agent with an ORBIT provider model
  on Claude Code fail, until the model is set to harness management (or the run uses
  OpenCode or Pi). Such agents still load and list.
- Writing a responsibility version refuses a cadence with a seconds or year field, as
  triggers and teams do; versions already stored with one keep running, at most once a
  minute.
- Exports and import reports keep flags whose names look like credentials, such as a
  provider's `skip_special_tokens: false`, and the token ids of known request parameters
  such as `stop_token_ids`; other values under such names, numbers included
  (`"password": 12345678`), are removed, and provider validation refuses them in a
  config. Importing an update keeps the stored value of each key an export removes, and
  only of those.
- The web pods restart when the chart-created platform Secret changes, so a new
  `auth.dev.token` reaches the web proxy as it does the API.
- The fake services in `deploy/compose/compose.fakes.yaml` join the workers network, so
  `http://fakes:8080/...` resolves from the mock worker and launched workers, where the
  tool broker runs, not only from the API.
- `make compose-up` creates an empty `.orbit-auth-export.json` before Compose mounts it,
  instead of letting Docker create a root-owned directory there.
- `make k8s-up` also builds the worker tools and Claude Code worker images, which profiles
  that add tools or run Claude Code refer to.
- `scripts/smoke-k8s.sh` fails on an HTTP error status, a failing `/healthz` included.
- The chart README no longer documents the nonexistent `worker.schedulerEnabled`, and says
  that node placement settings need `launcher.enabled=false` and that ORBIT does not read
  the `vault.*` settings.
- A Docker worker profile can no longer save, import or bootstrap a CPU limit below
  `10m` (0.01 CPU), which Docker refuses as `--cpus`; the launcher fails such a launch
  with the reason, and `ORBIT_DISPATCH_CPUS` below `0.01` keeps the default. A profile on
  another target keeps the limit, and its Docker and Compose snippets leave it out with a
  note. **Upgrade:** a stored `docker` profile with a CPU limit below `10m` cannot be
  saved again, even for another change, until the limit is raised. See
  [worker profiles](docs/guide/worker-profiles.md).
- With team isolation off, a lead of the owning access team now finds the team's private
  worker profiles' launches and its agents' change proposals in their lists, totals and
  the pending proposal count, as they could already open them by id.
- Pull requests created through a GitHub Enterprise Server connection are confirmed:
  the receipt carries the link, the completion comment links it, and a run with a
  rejected approval is no longer failed as "no pull request was confirmed". Links are
  checked against the instance of the connection.
- A connection's **Used by** list names the responsibilities that use it (without a
  link, as they have no page) and counts them in its summary; they were left out or
  linked to the Workers page.
- The audit log labels provider and connection tests ("Model provider tested",
  "Connection checked"), and the connection form shows a missing name under its field.
- A portable import's dry run reports a team skill that neither the installation nor
  the bundle provides as an unresolved reference again, instead of the import failing
  on it when applied.
- Saving an SMTP output with a new password, or switching an output to SMTP, no longer
  fails with "smtpCredential: unknown field".
- Saving a team refuses an unknown harness name, and starting a team run refuses an
  unknown or unavailable harness, instead of storing a run that then fails. A portable
  import's dry run reports an unknown team harness.
- A brief database outage while a worker loads a run's tool policies hands the run back
  to the queue instead of failing it for good, and a connection credential that cannot
  be read fails the run's context instead of starting it without GH_TOKEN or
  GITLAB_TOKEN.
- A portable import whose documents contain a NUL character (for example the YAML
  escape `"\0"` in a skill) is refused with a validation error, by the dry run as well,
  instead of failing with a storage error part-way through the import.
- `GH_HOST` for a worker's `gh` CLI follows the shared code host rules: a connection on
  `https://api.github.com` gives `github.com` (it gave `api.github.com`), and a GitHub
  Enterprise base written with `:443` no longer keeps the port.
- `GET /api/v1/settings/oidc` returns the settings in effect when no OIDC settings are
  stored, instead of empty values: the `ORBIT_OIDC_*` configuration when OIDC is set up
  in the environment, otherwise the defaults (scopes `openid profile email`,
  auto-provisioning on, claims `groups` and `email`).
- An agent's memory list treats an empty `?kind=` as no filter (it returned nothing),
  and an agent's execution list checks `?status=` like the organisation-wide list: an
  unknown status is a 400 instead of an empty page.
- `PATCH /api/v1/triggers/{id}` refuses fields other than `enabled` with a 422, instead
  of answering 200 and recording an audited change that changed nothing.
- Rotating a provider or connection credential in an update that is then refused keeps
  the old key working and leaves no orphaned secret, and renaming a provider or
  connection to a name already in use is a 409 instead of a 500.
- The self-learning proposal list applies its limit after hiding proposals on
  resources the caller cannot see (a page could come back short or empty), and the
  self-learning, memory and change proposal lists answer an out-of-range `limit` with a
  400 instead of clamping it.
- `GITLAB_HOST` for a worker's `glab` CLI follows the shared code host rules: a GitLab
  base written with `:443` or an upper-case host gives the same URL as the plain one.
- A JSON request without a JSON content type answers 415 with the code
  `unsupported_media_type` (it said `bad_request`), and other rejected bodies keep the
  code of their status.
- A skill PATCH applies the name rule of create: a blank name or one longer than the
  limit is a 422 instead of being stored.
- Rotating a connection's or provider's credential points environment mappings and
  worker profile mappings that alias its secret at the new one, instead of leaving
  them on a deleted secret that fails their runs. Rotations of one credential take
  turns, so overlapping ones leave the mappings on the secret the connection or
  provider holds at the end and delete every secret they replaced.
- Testing a provider stores the models it found only while the provider still has the
  endpoint and credential that were tested, and writes nothing else, so an edit saved
  during the test is no longer reverted.
- The worker launch list pages in the database over the launches the caller may see:
  launches past the newest hundred are reachable, a team member sees their team's
  launches however many others exist, and `total` counts the visible launches.
- The self-learning and auto mode settings answer a storage failure while loading their
  provider as a storage error, not as a 422 "provider not found".
- An execution idempotency key longer than 200 bytes is refused (422) instead of being
  ignored, which let a retry start a second execution.
- Starting a team run checks the harness its steps will use, including a
  `harnessOverride` in the run payload: an unknown one is refused before the run is
  stored, and a usable one is no longer refused because the team's own harness is
  disabled.
- The OpenCode Markdown import refuses a NUL character decoded from a frontmatter
  escape in the name, description or model with 422 instead of a storage error.
- A first save of the OIDC settings that sends only some fields keeps the defaults the
  settings page shows for the rest; it used to store `autoProvision: false` and empty
  scopes and claims, turning auto-provisioning off at the next sign-in.
- The `settings.oidc.update` audit record also names the email claim, scopes and
  redirect URI, and counts the group and team mappings instead of listing them, as its
  documentation says.
- A bulk restore preview counts the seats its earlier rows would take, so with one
  agent seat left it no longer reports every archived agent as restorable; a real bulk
  restore reads each agent's status under the licence lock.
- Bulk lifecycle audit records list the ids they changed or permanently deleted.
- An empty connection rename is refused with 422 instead of being ignored, and a worker
  token needs a non-empty name.
- Renaming a worker profile or an access team onto a name or slug already taken answers
  409 instead of a 500 storage error.
- The OpenAPI document keeps a handler's own description of an error status (such as
  when a delete is refused with 409) instead of replacing it with the generic error
  response; the error envelope stays its body.
- Reading an agent's continuous runtime needs sight of the agent, like its executions,
  instead of manage access; starting, stopping and restarting it still need manage.
- Starting a continuous runtime with `intervalSeconds` outside 5 to 86400 answers 422
  instead of silently clamping the value.
- The OpenAPI document declares the execution event stream's `afterSeq`, the tool
  policy list's `limit` and `cursor`, partial PATCH bodies for worker profiles, tool
  policies and access teams, and a nullable `expectedUpdatedAt` on the agent team
  PATCH.
- Deleting a skill, tool policy, worker profile or access team records its name in the
  audit log.
- A worker profile env name the launcher would refuse (it must start with a letter or
  `_` and contain only letters, digits and `_`) is refused with 422 when the profile is
  saved, instead of failing every launch.
- Auto mode asks an OpenAI-compatible decision model for the JSON answer
  (`decision`, `risk`, `reason`) that ORBIT accepts. Before, the request asked for
  one word, so a model that followed it was always treated as invalid and the
  fallback applied.
- GitHub work sources without a credential send a `User-Agent` when they list
  issues, comment and change labels. GitHub refused these requests before.
- A GitHub issue whose labels differ in case from the work source's labels (for
  example `Ready` and `ready`) is claimed instead of being marked unclear when an
  interrupted claim is checked again.
- The composer and self-learning model calls stop with "provider credential could
  not be read" when a provider's stored key cannot be decrypted, and with "provider
  credential is missing" when the key is no longer in the secret store, instead of
  calling the provider without a key.
- The Exchange connector's catalog description names sending, replying,
  forwarding, marking and moving mail, which it offers besides searching and
  reading.
- Self-learning writes the `self_learning.proposal_created` and
  `self_learning.proposal_applied` audit entries for skill proposals too, as it
  already did for agents, so an instruction change applied to a skill without
  review appears in the audit log.
- Saving a team refuses repositories that would share a workspace directory (the
  same path, compared without case, or one path inside another) and names both.
  Workers refuse such a checkout, so the problem showed only when a run started.
- Saving a team accepts a repository with an empty or missing workspace path, which
  the team form sends when the path field is left blank. It uses the default
  directory, as workers already did, instead of being refused as an unsafe path.
- Saving a team refuses a repository workspace path that starts with `\` or
  contains `:`, which workers refuse at checkout, so the problem no longer shows
  only when a run starts.
- Saving a team refuses a repository name that workers do not check out, such as
  `acme/`, `acme//app` or a name with spaces or `?`. A name is `owner/repo`, or a
  GitLab project path with subgroups, made of letters, digits, `-`, `_` and `.`.
- A schedule occurrence whose start keeps failing with a temporary storage error no
  longer holds back the other due schedules: the scheduler steps past it for the
  rest of the tick and retries it on the next one. Before, every other due schedule
  waited behind it, tick after tick. A second such occurrence in the same tick still
  ends the tick.
- The execution preflight checks that the identity may use the agent before it
  checks whether the agent is archived. Re-running an execution of an archived
  agent the caller may see but not use answers 403 instead of 400, and a background
  start for an owner who lost the agent is refused as not found.
- A work source whose connection names a credential that is no longer in the secret
  store is not polled, and the team shows "the work source connection's credential
  is missing". Before, GitHub and GitLab were asked without a credential. The
  overlap check when a team is saved no longer asks without it either.
- The Exchange connector keeps the case of EWS folder ids in `allowedFolders` and in
  `mail.search` and `mail.move`; only well-known names such as `Inbox` match in any case.
  It used to lower-case every folder, so an id never matched its folder. A folder in a
  search is now XML-escaped as it already was for a move.
- When the API applies the JetStream size cap and duplicate window to an existing stream,
  it keeps the stream's other settings, such as replicas and retention age. It used to
  reset them to the defaults.
- A worker launch fails with an error naming the variable when the profile's stored env
  is not a map of names to strings, which releases before #203 could store. The launcher
  used to drop all of that profile's env without a word. **Upgrade:** a profile saved
  before #203 with such env now fails to launch; save it again with string values (an
  update no longer keeps a stored value that is not a string).
- The OpenCode adapter writes a platform provider's headers under `options.headers` in
  `opencode.json`. They used to be written as top-level provider options, which OpenCode
  does not send as headers, and a header named like an option (`baseURL`) replaced that
  option.
- The Exchange connector reads text with `&`, `<` or a character reference whole. A
  subject such as `Q & A` used to read back as `A`, a body was cut at the first such
  character, and `mail.reply` and `mail.forward` sent the cut text. S3 listings had the
  same fault: a key `orbit/a&b.txt` was listed as `b.txt`.
- `mail.get` (and so `mail.forward`) reads a message that has attachments but no body
  text. It used to fail with "EWS returned no message".
- `mail.search`, `mail.attachments.get` and the connection test report an error that EWS
  returns with HTTP 200 (`ResponseClass="Error"`), such as a configured folder that no
  longer exists. A search used to return no messages and an attachment that was gone an
  empty file.
- `mail.get` reports To and Cc recipients apart (`to` and a new `cc` field); Sender,
  ReplyTo and Bcc addresses are no longer listed under `to`. A reply to all goes to the
  sender and the To recipients, with the Cc recipients on Cc.
- The Exchange connector looks up configured folder ids in `allowedFolders` with
  GetFolder as it does well-known names, and compares the ids EWS returns. A message was
  refused when EWS reported its folder in another id form than the one configured.
- The worker bootstrap's Compose snippet sets `cpus` and `mem_limit` in the form Docker
  reads (`0.5`, bytes), as the `docker run` command already did. It used to print the
  Kubernetes quantities (`500m`, `256Mi`), which Compose refuses.
- The Kubernetes connector's list tools ask for at most 500 items per request and read
  the arguments `limit` (1 to 500) and `continue` (the token the API server returns in
  `metadata.continue`); the tool schemas agents see do not list them yet. An answer larger than 8 MiB is refused with a hint to narrow the
  query instead of being read whole. An error page that is not JSON is reported by its
  HTTP status, for a tool and for the connection test; it used to read as "invalid
  Kubernetes response".
- A Claude Code run reports every block of a stream message: text before a tool call and
  every tool call of a message, and every tool result of a message, each with the id of
  its call (`toolUseId`). Only the last tool call or result of a message used to be
  reported, and its text was dropped from the events.
- When run input is too large for the prompt, a shortened value's marker counts the bytes
  left out of the original value. A value shortened twice used to report only the bytes
  removed the second time, and shortening kept re-reading the whole input up to 64 times
  when it could not get any shorter.
- The mock harness applies `stepDelayMs` (the pause before each of its three steps, 50 ms
  when unset). The setting was accepted and validated but never read. The seeded demo
  agents set 120 ms, so their mock runs take about a fifth of a second longer.
- Archiving a finished run no longer sends its outputs a second time after the
  first delivery record was pruned.
- A team run cancelled while its next step was starting no longer leaves that
  step's execution queued for a worker; the step creator stops it again, as
  #393 intended.
- GitLab issues of teams without a delivery policy get only the label changes an
  outcome needs: a retry no longer removes and adds the same ready labels, and a
  completed or failed outcome removes a done, failed or ready label an earlier
  attempt left.
- The completion comment on a GitLab issue of a team without a delivery policy no
  longer repeats URLs from the agent's output. Like the GitHub comment, it links
  only change requests ORBIT verified, and ORBIT verifies none for such GitLab
  runs, so the comment is fixed text.
- A team without a delivery policy posts its completion comment once, also while the
  code host refuses label updates. Before, every retry of the outcome posted it
  again. The labels the outcome takes off are written before the comment, and
  migration `0128_team_run_outcome_comment.sql` records the posted comment on the
  run, so a retry writes only the labels.
- The team-run loop no longer stops for up to 20 seconds at each run whose outcome
  another caller is applying. It moves on and applies the outcome on a later pass
  if it is still open. Only an operator's cancel still waits.
- Settled schedule occurrences are deleted after 30 days. Every scheduled firing
  added one, and none was ever removed.
- Renaming a provider also updates the workflow nodes of Agent Teams that name it.
  Before, those nodes kept the old name and their runs failed.
- An environment mapping that an Agent Team or worker profile uses can no longer be
  deleted; the delete returns `409` and lists them. A provider can no longer be
  deleted while an environment mapping or worker profile names its stored
  credential.
- Pausing or retiring a responsibility while one of its occurrences is being
  dispatched no longer starts that occurrence's work. It is recorded as skipped.
- The connection usage list (`GET /api/v1/connections/usage`) and the connection
  delete check name the responsibilities that act through a connection.
- An agent can no longer be deleted permanently while one of its executions is
  queued, running or awaiting approval.
- Two owners deactivating or demoting each other at the same time can no longer
  leave the organization without an active owner, and the last active owner can no
  longer be given another role.
- An intake source whose stored descriptor this release cannot read can be paused
  again.
- Team leads with team isolation off find their team's private resources in lists,
  as they already could open them by id ([ADR 0011](docs/decisions/0011-multi-team-access-model.md)).
  This includes change proposals on those agents and skills, and the dashboard's
  count of pending changes.
- OIDC role sync no longer takes the Owner role from the organization's last active
  owner. That login keeps the Owner role and the API logs a warning once per user.
  Requests of that owner no longer lock the owners' rows.
- The execution page shows every event of a run with more than 500 events: it reads the
  history page by page, and the live stream resumes after the last loaded event instead of
  replaying the whole run on every connect.
- People whose role or API token holds the `*` permission see every control the API allows
  them (settings, tokens, stop, retry, archive and delete).
- Auto mode and self-learning settings are read-only for people without `settings:write`.
  The self-learning form shows load errors instead of a skeleton, checks its numbers
  against the API's limits next to each field, and asks for a model once an analysis
  provider is chosen. The auto mode form checks its numbers the same way and asks for a
  provider and model before an enabled save or a connection test.
- Approving a self-learning proposal refreshes the agent or skill, its versions, change
  proposals and the dashboard, and only the clicked proposal shows a spinner.
- Connection, environment and output pages say "not found" only when the object is
  missing, "no access" for a 403, and offer Retry when loading failed.
- Adding items to a team's queue counts only new items and says how many were already
  queued.
- Starting a team run sends an idempotency key, so a double click or a retried request
  starts one run.
- An API error without a response body keeps its status, so an expired session goes to
  sign-in and pages can tell "no access" from "not found".
- A published agent or team shows its Agent Card path after a reload.
- Deleting agent memory asks with a destructive confirmation, and "Clear all" no longer
  states a count taken from a capped list.
- The worker bootstrap dialog no longer asks for a database, NATS or master key, which
  workers do not use.
- Agent Studio no longer offers an ORBIT provider for an agent whose stored harness cannot
  use one (Claude Code), and warns when an agent's ORBIT-managed model would be refused on
  its harness or the installation default.
- A worker profile stored with "Selected agents" and no agent opens with the problem
  shown at the agent list, so it can be fixed before saving.
- Saving a GitLab or webhook connection no longer rewrites its URL fields when the URL was
  not changed. A GitLab connection with a separate clone host keeps it, one without
  `cloneBaseUrl` does not gain one, and a rename no longer asks for the credential again.
- Clearing a model provider's context window or max output now removes it instead of
  keeping the stored value. An Anthropic provider saved without a base URL no longer
  gains the default one on edit, so a rename does not ask for the API key again.
- The provider form shows what the API refused next to the field it names, including
  the base URL, model, limits and the harness provider name, instead of only in a list.
- Agent Studio requires a model when ORBIT manages it, as the API does, and no longer
  offers "Provider default" there. A missing provider or model shows next to its field.
- Emptying the Agent Studio timeout to type a new value no longer saves a one-second
  timeout. An empty box means the 5-minute default, and an out-of-range value says so.
- Agent Studio stops at 50 constraints and 20 triggers and checks an event subject's
  characters and length, with the error next to the field, instead of failing on save.
- Team Studio checks the timeout and the work source's max items, max attempts and poll
  interval against the API's ranges, and an emptied box is an error next to it instead
  of a 0. Ready labels can be typed with commas and spaces again.
- Team and connection forms show what the API refused in the section that holds the
  field, as the agent, skill, output and provider forms do, instead of only in a toast.
- Saving an agent team that someone else changed while it was open is refused instead of
  overwriting their change.
- Jumping from one model provider, connection, output or environment edit page to
  another through the command palette starts a fresh editor instead of carrying over
  the previous form.
- A new output starts on specific agents, and "Every agent" is offered only to owners and
  admins, who are the only roles the API lets manage an organization-wide output.
- Replacing an output's stored SMTP or S3 credential requires both parts. Typing only
  one of them no longer sends an incomplete credential.
- Cancelling a run, deciding its approval or watching it finish no longer rereads its
  whole event history page by page. The live stream continues the history instead.
- Approving or rejecting a self-learning proposal also refreshes the open change proposal
  it created.
- The Start work page no longer says teams cannot run on a schedule. It points to the
  team's triggers in Team Studio.
- A team with two repositories that would share a workspace directory (such as
  `acme/web` and `partner/web` without a `path`, or one path inside another) fails
  its checkout with a clear message instead of using the first clone for both.
- A long-running harness instance is replaced when the credential of its model or of
  a subagent model is rotated, instead of keeping the old one until it restarts.
- Audit rows of a tool call name the connection of the binding that served it. With
  GitHub and GitLab both bound, a GitLab call was recorded under the GitHub
  connection because both serve capabilities of the same name.
- A reviewed GitHub pull request is confirmed when GitHub spells the repository in
  another case than the connection does, instead of being reported as an unconfirmed
  identity after it was created.
- A reviewed GitHub or GitLab push of a repository whose default branch is not `main`
  can be reviewed when the run names no branch: the change is compared with the
  remote's default branch instead of a `main` the shallow checkout does not have.
- A GitHub pull request without a `base` and a GitLab merge request without a
  `targetBranch` target the branch the run's checkout of that repository was cloned
  from (a team repository's own `branch`, the run's branch when the run has no
  repository list, else the remote's default branch) instead of `main`. The worker
  writes that branch into the call, so the reviewer, the write receipt and the code
  host all see it. A repository the run has not checked out still gets `main`.
- A reviewed push of a team repository without a `branch` of its own is compared with
  the remote's default branch, from which the repository was cloned, instead of the
  team's `branch`, which the shallow clone does not have and which made the review
  evidence incomplete.
- The Start work issue lookup works with GitHub Enterprise connections. It required
  the issue's web address to be on `github.com` and refused every issue of another
  instance.
- A native tool call that auto mode denies is recorded once in the run's events and
  the audit log, not twice.
- Agent memory is read and stored when the task or the run's summary contains a NUL
  character; the worker replaces it as in every other request, instead of the API
  refusing the request.
- The worker reads GitHub, GitLab and X answers up to 8 MiB. A larger answer is
  reported as too large instead of being read whole into memory or, when it could
  not be parsed, passed on as an empty response.
- A run cancelled before its single-execution worker (a docker driver container or a
  Kubernetes Job) started it ends `cancelled` without an "execution runner failed"
  error event, now that the API refuses the context of such a run. The docker driver
  also stops reporting a runner failure for a run that ended or was asked to stop
  before its container exited unsuccessfully.

### Security

- Self-learning's auto-apply mode no longer passes by change review (#820). It applies a
  change only while the change review policy is off; under **Changes made with API tokens**
  or **All changes** the proposal waits for a person. An applied change names
  `self-learning@orbit.local` as its approver, no longer the person who started the run or
  an Owner. Turning auto-apply on, or changing its resources, provider or model, needs
  every permission (an Owner). **Upgrade:** with auto-apply and change review both on,
  proposals now wait in **Review → Changes**.
- A connection's capabilities are now a limit: an agent can use one only when both its own list and the connection allow it. **Check before you upgrade:** an agent that asked for more than its connection lists loses that capability. The connection page names those agents. A connection without a list keeps working as before, and one that only reads no longer gives its credential to `gh` or `glab` ([ADR 0031](docs/decisions/0031-connection-limits.md)).
- In native agent teams with `nativeSubagentConnections`, OpenCode receives exact
  permission rules per agent: the primary agent is denied connector tools outside its own
  bindings, and each helper denies every other connector tool in the execution. Connection
  credential leases are limited to the resolved set of agent bindings and shared team
  connections (#982).
- A limit typed in Connection Studio is always stored, or Save stops and names the field.
  **Allowed repositories** (GitHub), **Allowed folders** and **Allowed recipients**
  (Exchange) and **Allowed buckets** (S3) accepted only a JSON list. Text such as
  `owner/repo` was dropped as soon as another field changed: a new GitHub connection was
  saved without a limit, and an edited one kept its older, wider list. Entries are now
  separated by commas, and a JSON list still works. On Kubernetes, a change to
  `namespaces` in **Advanced** is no longer undone by Save. The API refuses an `allowed*`
  limit that is not a list of entries, and a GitHub entry that is not `owner/repo`; it used
  to store them, and text in place of a list was no limit at all. The connection page says
  when a GitHub or GitLab connection has no limit. **Upgrade:** open each GitHub connection
  and check **Allowed repositories**; existing connections are not changed.
- A tool policy with a blank `commandRegex` is refused, and a deny or
  require-approval rule stored with one now restricts instead of matching nothing.
- Exports and import reports redact keys such as `accessTokens`, `refreshTokens` or
  `apiTokens` again; only exact token budget names such as `maxTokens` are kept.
- Provider configs refuse credential headers (such as `api-key`, `x-goog-api-key`,
  `Proxy-Authorization`, `Cookie`, `X-Auth-Token`, and names ending in `key` or `auth`
  such as `Ocp-Apim-Subscription-Key`, `X-Functions-Key` or `Helicone-Auth`, but not
  idempotency or cache keys such as `Idempotency-Key`), request parameters that hold a
  credential (such as `api_key`, a nested `access_token` or `"password": 12345678`;
  flags and token parameters such as `stop_token_ids` pass), header and parameter
  values that look like keys, and a `baseUrl` with `user:key@`, a query string, a
  fragment or no host, so a key is no longer stored in plain text and returned by the
  API. A provider already saved with such a header keeps it: saving or importing the
  config with the header unchanged is accepted, a new or changed one is refused.
  **Upgrade:** a provider saved with such a request parameter or base URL fails
  validation the next time its config is saved or imported. ORBIT sends a provider's
  credential only as `Authorization: Bearer` (`x-api-key` for Anthropic), so move the
  key into the credential when the endpoint accepts that; a gateway that needs it under
  another header name keeps its stored header for now.
- Creating, updating or importing a tool policy refuses unknown matcher keys, so a
  misspelled key such as `comandRegex` no longer saves a rule that matches every call.
- An allow tool policy with `pathGlob` covers a call only when every path in it
  matches (working directories and paths under other path keys such as
  `notebook_path` included); a path outside the glob could ride along with one inside.
- The OpenCode and Pi workers in `deploy/compose/compose.harnesses.yaml` join only the
  workers network, like the mock worker, instead of the network with PostgreSQL, NATS and
  the Docker-socket launcher.
- `scripts/deploy.sh` passes reused fixed-worker tokens in an owner-only temporary values
  file instead of on the `helm` command line, where any local user could read them in the
  process list, and leaves the launcher token to the chart's own lookup.
- A stored agent spec that no longer reads fails a request or a team step with "stored
  agent configuration is invalid"; the parser's description of the stored document is
  logged instead of returned in the error and kept in the run's error.
- A step of a team with no owner, in a run nobody requested by name, is now checked at its start as the step agent's owner, the identity its worker context is served for, instead of starting under platform authority and being refused later.
- An A2A task id reaches only runs of the agent or team it names: `tasks/get`,
  `tasks/resubscribe` and `tasks/cancel` with another resource's run answer not found,
  and A2A calls need the permission that reads the run through the REST API.
- An API token that holds only part of its owner's role can no longer create a token
  with the `*` scope, which would have held the whole role.
- A disabled worker profile's token no longer receives the profile's environment
  secrets from `GET /api/v1/worker/env`.
- Drafting with a model in the composer, and choosing the provider for self-learning or
  auto mode, need use rights on the provider: a provider the caller cannot see reads as
  not found and is not called.
- A disabled provider no longer hands its credential to a run whose agent names it under
  harness model management.
- Workers get a connection's credential (the broker's connection lease and the GH_TOKEN
  or GITLAB_TOKEN of a run's context) only while the run's principal may still use the
  connection, and no credentials at all once the run has ended or was asked to stop.
  The principal is the identity the run's start was checked for: the requester, or for
  background runs the work contract's owner, the team's owner, the trigger's owner or
  the agent's owner. A step of a team that has no owner acts for the agent's owner
  instead of with platform authority.
- Cancelling a team queue item needs `executions:cancel`, like cancelling the team run
  it stops.
- Rerunning a team run and verifying its delivery check the caller's use of the team
  first: a run of a team the caller cannot see is not found, instead of answering
  whether it is active (or using up a recorded recovery resolution).
- Validation errors of PATCH requests (outputs, worker profiles, roles, access teams,
  environment mappings and agent teams) and of the OIDC settings name the kind of a
  wrongly typed value instead of echoing the value, which may be a credential put in
  the wrong field.
- Enabling or disabling a worker profile and rotating, issuing (bootstrap) or revoking
  worker tokens are now recorded in the audit log.
- A worker profile with `agentScope: selected` and no agents on its list no longer
  serves every agent: saving or importing one is refused, and a profile stored that way
  claims nothing new (runs its token claimed before the upgrade still report and
  finish; a run claimed before claims were bound to a token does not).
  **Upgrade:** give such a profile the agents it should serve, or set it to all agents;
  a run claimed before token binding by such a profile is refused and then ended by the
  reaper.
- Changing or deleting a trigger follows the agent or team it runs: someone who cannot
  see that agent or team gets 404 (it was 403), except that a trigger's owner may still
  disable or delete it (not enable it). Whoever manages an agent or team may enable,
  disable or delete its spec-managed triggers, which have no owner of their own; a
  trigger a user owns fires as that user, so turning it on needs manage rights on the
  trigger itself, while the agent's or team's manager may still disable or delete it.
- An Exchange connection's `ewsUrl` and an S3 connection's `endpoint` are checked
  against the outbound network policy when saved, and editing either needs the
  credential again in the same save, like the other connection URLs.
- The auto mode status card lists recent decisions only on executions the caller may
  view, unless the caller may read the audit log. It looks past decisions on hidden
  executions (up to 250) for the newest ten the caller may view.
- Turning auto mode on, changing which model decides while it is on, reviewing fewer
  changes or dropping the different-reviewer rule of change review need every
  permission (an Owner), like the other approval settings, not just `settings:write`.
- Launching a worker from a profile by hand
  (`POST /api/v1/worker-profiles/{profile_id}/launch`) needs manage rights on the
  profile, as the access matrix says, not only sight of it.
- Changing an SMTP output's host, port or transport security needs `smtpCredential`
  again in the same save, so the stored username and password are not sent to a new
  server.
- A provider or connection whose credential reference points at a secret that is gone
  is no longer called without it: testing it is refused (409), a worker's connection
  lease is refused (409), the auto mode test reports the missing credential, and an
  auto mode decision takes the fail-closed fallback.
- Auto mode and self-learning settings of the wrong type are refused without echoing
  the refused value, which may be a credential pasted into the wrong field.
- Recovery refresh and resolution errors no longer return the text of a failed code
  host or storage read; storage errors keep their status, anything else is logged and
  answered generically.
- The execution event stream's `error` event carries the error envelope's message, not
  the storage error's text.
- Running an archived agent, patching a worker profile, and renaming or deleting an
  access team check access first: a caller who cannot see the agent, profile or team
  gets 404 instead of an answer that reveals its state (archived, a validation error,
  or 403 for a team they are not in).
- An A2A endpoint answers `tasks/get`, `tasks/cancel` and `tasks/resubscribe` only for
  runs of its own agent or team; another resource's task id is not found there.
- The worker list follows worker token visibility: a worker of a profile the caller
  cannot see (or of no profile, for anyone but an Owner or Admin) is listed without its
  reported `hostname`, token, profile or credential findings. Its worker id, which
  defaults to `worker-` plus the host name, is still shown.
- Recording a task verdict needs use access to the agent team, not only sight of it.
- Testing a stored provider or connection, which sends its stored credential upstream,
  writes a `provider.tested` or `connection.tested` audit record (name, outcome; no
  credential or upstream text).
- A worker profile's `glab` and `gh` tokens go only where the CLI is told to send them:
  a GitLab clone base the code host rules refuse falls back to the API base for
  `GITLAB_HOST`, and when no base a GitLab or GitHub connection sets gives a host, the
  run's context is refused with a message naming the connection instead of handing out
  a token the CLI would send to gitlab.com or github.com.
  **Upgrade:** a GitLab or GitHub connection whose base URLs are all refused (for
  example a host with an underscore, credentials in the URL, a query or a fragment)
  now stops runs of profiles that allow the CLI with 409; give the connection a base
  URL the code host rules accept, or turn the CLI off in the worker profile.
- A first save of the OIDC settings merges onto the `ORBIT_OIDC_*` configuration, not
  the built-in defaults: saving only some fields no longer turns
  `ORBIT_OIDC_AUTO_PROVISION=false` (or another environment value) back to its default
  at the next start, and changing a trust field from its environment value needs every
  permission.
  **Upgrade:** the first save stores every `ORBIT_OIDC_*` value in effect, group and team
  mappings included; after it, later changes to those environment variables no longer
  apply to the stored fields, so change them under **Settings → Sign-in** instead.
- SMTP outputs connect to the addresses the outbound policy checked. Before, the
  host was checked and then looked up again when connecting, so a name that
  changed its answer in between (DNS rebinding) could reach an address the policy
  refuses. The certificate is still checked against the configured host name.
- A worker profile can no longer set the variables the worker launcher sets for its
  workers, such as `ORBIT_API_URL`, `ORBIT_WORKER_TOKEN` and `ORBIT_WORKER_ID`. On
  Kubernetes a profile value used to replace the launcher's, so a profile could send a
  launched worker and its token to another host. The API refuses these names when a
  profile is saved, the launcher refuses them at launch, and in a worker pod the
  launcher's entries now follow the profile's. **Upgrade:** a stored profile that sets
  one of these names (also `HOME` or `ORBIT_WORKSPACE_ROOT`) fails to launch, with an
  error naming the variable, until the variable is removed from it. Such a profile can
  still be edited: an edit that keeps its env (the web form sends every stored name)
  keeps the variable, and saving the env without it removes it. A new value for one of
  these names is refused.
- The OpenCode and Pi adapters refuse a session to resume that is not a session id
  (letters, digits, `-` and `_`, starting with a letter or digit), as the Claude Code
  adapter already did. The caller of the API supplies it, and the CLI read a value such
  as `--auto` as a flag of its own, which turned on OpenCode's auto-approval at an
  autonomy level that must not have it.
- The Exchange connector checks the EWS address against the outbound policy it was
  given, not one read from the environment again, and an NTLM call pins curl to the
  addresses that passed the check, so a second DNS answer cannot move it to another
  host.
- `orbit-license-cli keygen` no longer replaces an existing key file, and it creates the
  file readable by its owner only from the start. It used to truncate an existing signing
  key and create the new file world-readable before narrowing its mode.
- The worker launcher compares its bearer token in constant time and refuses to start
  when `ORBIT_LAUNCHER_TOKEN` is empty. With an empty token it used to accept any request
  that sent an empty bearer. **Upgrade:** set a non-empty `ORBIT_LAUNCHER_TOKEN` on the
  launcher and the API.
- Boolean auth settings (`ORBIT_OIDC_REQUIRE_VERIFIED_EMAIL`, `ORBIT_ALLOW_API_TOKENS`,
  `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS` and the other OIDC switches) are read in any case,
  and also accept `on`/`off`. A value such as `True` used to read as `false`, which
  switched verified-email checking off. **Upgrade:** the API refuses to start, naming
  the variable, when one of them holds anything else, and also when one is set but
  empty: a blank value used to read as `false` (so `ORBIT_DEV_AUTH_ALLOW_ANONYMOUS=`
  required the dev token and `ORBIT_ALLOW_API_TOKENS=` turned API tokens off). Set such
  a variable to `false` or remove it to use its default.
- The outbound address policy judges a NAT64 (`64:ff9b::/96`) or 6to4 (`2002::/16`)
  address as the IPv4 address it carries, as it already did for IPv4-mapped addresses.
  `64:ff9b::7f00:1` (loopback) or the metadata address in such a form used to pass.
- The Exchange connector's `mail.get`, `mail.reply`, `mail.forward`, `mail.mark_read` and
  `mail.move` act only on a message in one of the connection's `allowedFolders`. Before,
  only `mail.search` and the move target were checked, so an item id learned elsewhere
  reached any message in the mailbox. `mail.attachments.get` takes only an attachment id
  and is not yet bound to a folder.
- Debug output of a newly issued API or worker token, and of a launcher request, no longer
  prints the token or the worker-profile env values.
- A Docker worker launch fails, naming `resources.limits.cpu` or `resources.limits.memory`,
  when the profile's stored limit does not parse, and the bootstrap snippet returns a
  validation error for it. Both used to leave out `--cpus` or `--memory`, so the worker
  ran without that limit. **Upgrade:** a profile with such a stored limit fails to launch
  on Docker until it is saved with a valid quantity.
- The OpenCode, Pi and Claude Code adapters refuse a value that starts with `-` where it
  follows a flag as an argument of its own: the OpenCode agent and model, the Pi model,
  thinking level and skills, and the Claude Code model and allowed tools. An agent's
  harness settings could hold `--auto` as its OpenCode agent, which the CLI read as its
  own flag and so turned on auto-approval at an autonomy level that must not have it.
  Saving such settings now reports the field.
- The Exchange connector refuses an attachment over `maxAttachmentBytes` by the size EWS
  reports before it downloads or decodes it (`mail.forward` checks every attachment
  first), and it reads at most about that much of an attachment answer and at most
  32 MiB of any other answer. It used to read and decode the whole answer first.
- An NTLM call runs curl with `-q` (no `~/.curlrc`), without a proxy, and with only
  `PATH` and the CA bundle variables in its environment. A curlrc or a proxy variable
  such as `HTTPS_PROXY` could send the call around the addresses the outbound policy
  checked. **Upgrade:** NTLM connections no longer go through a proxy set in the
  environment.
- The OpenCode adapter writes a repository's own `AGENTS.md` under a heading that marks
  it as untrusted repository guidance that does not override ORBIT's instructions, and
  writes that heading once when it rewrites the file in the same workspace. ORBIT's
  section no longer names a fixed list of GitHub tools; the tools come from the bindings.
- `GET /api/v1/triggers` lists a trigger only to a user who can also see the
  agent or Agent Team it runs. The schedule triggers of a private agent,
  including their task text, were listed to every organization member with
  `agents:read`, as were API-created triggers of a private team.
- The dashboard's count of enabled triggers includes only triggers of agents and
  Agent Teams the caller can see.
- A work source connection whose stored credential is missing is no longer used
  without it. Outcome label and comment updates, label reads, the GitLab project
  check before a queue item starts, and the readiness probe now stop with "the work
  source connection's credential is missing" instead of calling the code host
  anonymously.
- A GitHub `repo.push` that policy allowed without a review no longer pushes a team
  repository checked out through another connection (a GitLab project or another
  GitHub connection) with that connection's credential. The push is refused before
  anything is recorded or sent.
- The MCP bridge (`orbit-worker mcp-broker`) and the Claude Code policy hook no longer
  send their loopback requests to the tool broker through an `HTTP(S)_PROXY` set in
  the harness environment, which exposed the execution's broker token and the tool
  arguments to the proxy.
- SMTP outputs no longer show Bcc recipients in the visible `To` header, and Cc
  recipients appear once.

## [0.45.0] - 2026-12-18

### Added

- Execution timelines now show **Memory** events: retrieved memory entries with kinds,
  sizes and bounded previews before the run, and the compact memory stored after a
  successful run (with warnings if retrieval/storage fails).

### Changed

- Guided setup now lives inside **Start work → Who** for creating an Agent or Agent Team for
  the current run (and remains available from Skills for skills), with a simpler three-step
  flow, plain-language standard-template wording, provider/model dropdowns from the
  provider catalog instead of a manual model field, editable prompt preview before opening
  the pre-filled Studio, and preserved Work draft/task after creation.
- Settings navigation is simpler: **General** replaces Policies and links to dedicated
  **Auto mode** (`/settings/auto-mode`) and **Self-learning** (`/settings/self-learning`)
  pages instead of stacking both large editors in one tab.
- The audit log moved out of Settings to its own **Logs** page (`/logs`) with real audit
  entries and details. Old Settings hash links (`#policies`, `#audit`, `#auto-mode`,
  `#self-learning`) redirect to the new locations.
- Worker profiles no longer assign or materialize skills. Skills are chosen on agents,
  agent teams or individual executions; profile skill selections are ignored/removed from
  the profile editor and API.

### Fixed

- Self-learning now starts analyzing only executions finished after it was enabled, skips
  the historical backlog, and keeps at most one open proposal per resource/base version.
  Migration `0126` collapses duplicate pending proposals and supersedes their linked
  change proposals.
- Auto mode's native System One adapter now sends the protocol's real request shape:
  `state` as a single text string for one input and choice options under
  `questions.<name>.criteria`, and reports bounded provider error bodies on non-2xx
  responses (helping diagnose 400s).

## [0.44.1] - 2026-12-18

### Added

- Intake sources can be paused, resumed and given another configuration without losing
  their place, each with a reason in the audit log (#743,
  [ADR 0024](docs/decisions/0024-intake-contract.md#what-an-operator-changes)). Nothing
  reaches this from the API or the web app yet. Migration `0125` adds columns to
  `intake_sources`.

### Changed

- Updated npm workspace dependencies (Radix UI, TanStack Query, Next.js, Lucide, fonts and
  related packages), patched Cargo dependencies (serde and croner), and pinned Docker
  images to Node 26.15 with matching version metadata.
- Release CI now uploads the worker binary and Helm chart sequentially so both assets are
  attached to the GitHub release without racing release creation.
- Scheduled responsibilities now enforce their daily occurrence budget across
  dispatchers and versions, using the local date of the scheduled tick. The
  occurrence history shows when the daily budget prevented admission.
- Worker and team environment mappings refuse managed Kubernetes connection
  credentials, including aliases by secret reference. Use the broker for
  access. New tool events omit sensitive operational and artifact payloads.

## [0.44.0] - 2026-12-17

### Added

- Guided composer at **Guided setup** (`POST /api/v1/composer/draft`) drafts agents, skills
  and teams from structured answers using deterministic templates and an optional
  API-callable model; drafts are validated, redacted, rate-limited and never auto-saved.
- Opt-in **Self-learning** analyzes completed execution traces for repeated/failed tool
  calls and approval detours, generating instruction-only optimization proposals with
  evidence, before/after text, estimated savings, audit and change-review integration.
  Agent and Skill pages show an **Improvements** section; settings are under Platform.
- Agent Studio's system instructions editor has an **Expand editor** full-screen dialog for
  comfortably writing and reviewing longer prompts.

## [0.43.0] - 2026-12-17

### Added

- Auto mode now has a **Test connection** action and a recent-decisions list, so operators
  can verify the classifier and see when it ran. The model selector uses the provider's
  model catalog when one is available.
- A stored artifact names the version of the responsibility its work ran under (#740), in
  the API (`responsibilityId`, `responsibilityVersion`) and on the run's page. Artifacts
  stored before this release do not have it.
- The content of stored artifacts can be removed by age: set
  `ORBIT_ARTIFACT_RETENTION_DAYS` (Helm `platform.artifactRetentionDays`). Off by default.
  Where an artifact came from and its digest are kept, and a run's page shows it as
  expired. Content that an unfinished run or piece of work may still need is kept.
- A run's page shows the typed artifacts it stored (#740): the content by kind, the agent,
  step and work it came from, and whether it still matches its digest. Revoked and changed
  content is not shown, and images an agent's text points to are not loaded.
- Work whose contract requires its stored report (`artifact_stored.v1`) can run, for one
  agent (#740, #741, ADR 0029). The worker gives the run a tool to store exactly that
  report, and the work is completed by the artifact its own run stored. It is **off by
  default**; an Owner turns it on with `PUT /api/v1/settings/work`. Such a run waits for a
  worker that has the tool.
- **Upgrade:** turn `runStoredReports` on only after every API replica and worker is
  upgraded, and turn it off before rolling back. An earlier API release ends such work as
  failed.
- The completion contract has a rule for a health investigation (#741, ADR 0028): it is
  completed only when ORBIT itself read the subject during the attempt, by its ids, and
  the findings were stored. No investigation is started yet.
- Storage for the intake contract (#743, [ADR 0024](docs/decisions/0024-intake-contract.md)):
  what a source reports is admitted once, under a fenced lease and in one transaction
  with its checkpoint. Nothing reads a source yet and nothing is started from it.
  Migration `0119` adds tables only.
- Worker API for intake (#743,
  [ADR 0024](docs/decisions/0024-intake-contract.md#over-the-worker-api)): a worker of a
  source's profile can hold the source and hand over what it read. Nothing reads a source
  yet. Migration `0120` adds two columns to `intake_sources`.
- GitLab CE 19.6.4 can verify a narrowly scoped, explicitly enabled project delivery after checking current project settings and the evidence captured when work started. Other GitLab deliveries retain the existing limit.
- A2A discovery also accepts the pre-0.3 `/.well-known/agent.json` path (including the
  `/invoke` form) so older LiteLLM clients can register ORBIT agents and teams.
- **Agent Memory v2**: curated `fact`, `preference` and `state` entries alongside compact
  `short_term`/`summary` run memories. Runs retrieve relevant entries by task relevance,
  kind and recency within configurable `maxEntries` and strict `maxContextBytes` limits.
  Agent Studio now edits memory settings, and the agent page has a **Memory** tab plus
  management API endpoints to add, edit, delete and clear entries. Worker run summaries are
  bounded instead of storing the full output.

### Changed

- Direct reruns of successful queue items return HTTP 409. Start a new item for another delivery.

### Fixed

- Worker launches no longer get stuck as `failed` while their Kubernetes pod keeps running:
  startup `CreateContainerConfigError` is treated as transient during a short grace period,
  failed launches revoke their worker token and remove the workload, leaked failed launches
  are cleaned up, and platform-follow profiles recover once on the desired image when their
  last old-version launch failed.
- Saving a team checks for overlapping sources behind different API addresses and refuses ambiguous instance identity.
- GitLab readiness checks the configured group identity and visibility without assuming access to individual projects.
- Pi now exposes broker-assigned connector tools to the model at autonomy levels 1 and 2 while keeping native tools read-only.
- Repository checkout events now identify the connector used for each clone, including GitLab in mixed workspaces.
- A Kubernetes launch no longer fails when its pod starts before the launcher has created the pod's env Secret. The pod waits up to 120 seconds for that Secret before the launch counts as not started.
- Concurrent Kubernetes launches and polls now share a limit of two kubectl processes per launcher to reduce memory spikes.
- GitLab review errors now distinguish refused credentials, changed project identity and moved branches before an approved write.
- An OpenCode execution now waits until OpenCode has connected to ORBIT's tools before the
  model is asked. Before, an execution on a busy worker could run without them and was
  still reported as succeeded. If the tools do not become available, the execution fails
  and says so.
- A turn on a long-running OpenCode instance now waits until OpenCode has connected to
  ORBIT's tools. Before, a turn that started too early ran without them and was still
  reported as succeeded. If the tools do not become available in time, the turn fails and
  says so.
- A long-running OpenCode instance whose workspace path contains a symlink now gets ORBIT's
  tools, and its permission requests are answered.
- A team's readiness now names the code host also when ORBIT may not connect to it. Before,
  it said "Not set on the connection", even when the connection sets one.

## [0.42.0] - 2026-12-15

### Added

- Control-plane auto mode (Layer 5 decision model) for tool calls in the deterministic
  default-ask band. Supports OpenAI-compatible and native System One protocols, with
  fail-closed fallback, per-execution call/token budgets, execution-event and audit
  provenance, settings API/UI, and a worker decision endpoint; provider credentials stay in
  the control plane.
- The Claude Code harness is available. It is tested against Claude Code 2.1.337: the
  pinned CLI, the real policy hook and MCP bridge and the worker's real broker run with
  a scripted model (allow, deny, approvals, hook failures, hostile workspace files,
  subagents, ORBIT tools and session resume; no credentials, part of CI), and a run
  against a real model was recorded on macOS arm64. Claude Code uses its own
  credentials: give the worker profile an environment mapping that sets
  `ANTHROPIC_API_KEY` or `CLAUDE_CODE_OAUTH_TOKEN` from a stored secret. Platform
  providers are not supported. The version is pinned in
  `versions.json` (#41). See
  [the runtime contract](docs/architecture/runtime-contract.md) and
  [Testing](docs/development/testing.md).
- A continuous runtime can be restarted in place (`POST /api/v1/agents/{id}/runtime/restart`,
  **Restart** on the agent page): the run in progress is cancelled, the count of failed
  runs and the backoff are cleared, the next run starts at once, and a worker that keeps
  a harness instance for the runtime replaces it. Every runtime response now carries
  `phase` (`starting`, `running`, `degraded`, `stopping`, `stopped`) and `phaseReason`,
  which the agent page shows. Failover of a runtime's instance between two workers is
  tested against the real lease (#88). See
  [the domain model](docs/architecture/domain-model.md#agentruntime) and
  [the runtime contract](docs/architecture/runtime-contract.md#failover).
- One worker at a time holds a continuous runtime's long-running harness instance: a
  lease with a fencing token in the control plane, renewed by the worker, so several
  workers can set `ORBIT_WORKER_INSTANCES=true`. A stopped runtime's instance ends
  within one renewal, and the runtime API and the agent page show which worker holds
  it (#88). See [the runtime contract](docs/architecture/runtime-contract.md#the-instance-lease).
- An intake contract for sources of work that are not polled by a model: state and
  event records, opaque positions, fenced readers and acknowledgement only after
  admission ([ADR 0024](docs/decisions/0024-intake-contract.md), #568). It comes with a
  reference admission and a test suite for adapters. Nothing reads a source through
  it yet.
- A workflow step can hand one small typed object to the next step (#610). Declare
  its shape on the step as `outputSchema` (a closed subset of JSON Schema, checked
  when the team is saved); the step reports the object with its outcome through
  `report_outcome`, ORBIT checks it and stores it with the label or not at all, and
  the next step receives it as `previousData`. A step that finishes without its
  object is not routed on: it fails, or waits for a person where no line handles
  its failure. Set through the API: the web editor keeps the schema and has no
  field for it yet. Migration `0108` adds `team_steps.reported_data`. Upgrade every
  API replica before saving a team with `outputSchema`: an older replica that
  advances the run does not know the field and would start the next step without
  the data. See ADR 0027.
- The worker's tool broker serves a workflow step with outcomes the tool
  `report_outcome`, as another way to report than the `OUTCOME:` line of its answer
  (#610). Tested against the broker and the API; not yet run with a real harness. The tool offers exactly the step's outcomes, the
  first report stands and it wins over the line; the line still works, and a step shows
  how its outcome was obtained (`reportedVia`). A report only chooses the next step and
  is never evidence of a delivery. **Upgrade:** any order. A worker serves the tool only
  when the API sent the step's outcomes, so the tool appears once both run this release.
- Agent and team run dialogs preview GitHub broker permissions, repository scope and direct CLI credential exposure.
- Execution details now include immutable dispatch manifests with version identifiers, skill and policy digests and CLI credential exposure flags.
- Start the private Compose stack and verify a mock run with one local command.
- Read a GitHub issue from Start work with an Observe agent and a mock worker, without a model key.
- Document tested GitHub configurations and require fresh-install and upgrade evidence for release tags.
- GitHub work sources can record a versioned completion policy on queue runs. This records intent only. Existing success and issue label behavior is unchanged.
- GitHub queue runs can record worker check receipts against the exact commit, including an optional baseline and separate final results.
- Team runs with a tested pull request policy now store a verification of the delivered pull request against GitHub: issue link, base, head commit and pull request count. Read it at `GET /api/v1/team-runs/{id}/delivery`. The result is recorded only. Upgrade the API before the workers.
- Approvals show the diff, the required checks for the proposed commit and the resolved target of a GitHub change, so a reviewer can decide in the web app without a checkout. Decisions take an optional note, and a decision that lost a race reports who decided.
- **Task measures**: `GET /api/v1/task-measures` reports, per delegated task and per
  window, whether the change was accepted by a person, merged, declined, abandoned or
  unresolved, with attempts, retries, decisions, waiting time, interventions, rework,
  tokens and cost, segmented by code host instance. A reviewer records a verdict with
  `POST /api/v1/agent-teams/{teamId}/queue/{itemId}/verdict`; operators state their own
  versioned prices with `/api/v1/model-prices`. Unknown values stay `null`, and a cost
  with unpriced or subscription usage is marked as a lower bound. See
  `docs/architecture/task-measures.md` (#670).
- Added a versioned repository benchmark with 32 scored tasks (30 historical changes and two where the right result is to stop without a change), a matched manual comparison, offline scoring and separate stop and diagnosis controls.
- The benchmark maps each task to a connected GitHub.com or disconnected GitLab-on-Kubernetes profile, with per-profile prerequisites and change linkage, and mirrors the five repeat tasks on the other profile without counting them twice.
- A separate operational suite of 20 cases (namespace diagnosis, reviewed remediation, image drift and incident-to-change handoff) is frozen with human baselines, rubrics, event traces and limits, and scored apart from the repository tasks.
- Shared contracts for verified delivery on GitHub and GitLab (ADR 0020): work is
  identified by tenant, code host instance, stable repository id and issue, apart from the
  connection used; an attempt has a version 2 binding whose digest evidence carries; and
  each guarantee of the delivery chain is named, with one rule that refuses work before
  dispatch when the code host adapter or the worker does not guarantee what the goal
  needs. GitHub version 1 records are read unchanged and keep their status. Nothing is
  wired into dispatch yet, so behaviour does not change.
- A GitLab work source accepts a completion policy (read-only or tested change), set over
  the API. When a queue item starts, ORBIT reads the project from GitLab and freezes the
  project id and path, the issue, the goal, the connection and the attempt for that run
  (a version 2 delivery binding, ADR 0020). The start is refused, with the reason on the
  item, when the project cannot be resolved, lies outside the source or the connection's
  allowlist, or the item or its payload names another project.
- A new delivery result, `unverified`: the run finished and ORBIT cannot verify its
  delivery on that code host yet. Every finished GitLab policy run gets it today, with
  the missing guarantees listed. Such a run is never retried automatically; its issue
  gets the failed label and its queue item is closed for a person to look at. The team
  history, the queue and the run page show it as "Not verified", in GitLab's words, next
  to the status of the run. Checked against a GitLab stand-in only, not a live GitLab.
- Worker check receipts for GitLab policy runs. With a tested-change goal the worker runs
  the policy's fixed checks in its checkout of the project and reports each result bound
  to the attempt, the GitLab instance, the project id, the commit and the tree (a version
  2 receipt, ADR 0020). A receipt of another project, issue, run or rerun proves nothing,
  also when the commit is the same. The receipts are returned in the run's delivery
  evidence (`checkReceipts`) as local worker checks; the web app does not show them yet. They do not make a run verified yet: the delivered commit is not
  read from GitLab so far, and ORBIT never reads GitLab pipelines or commit statuses.
  Checked with real Git repositories, PostgreSQL, the worker binary and a GitLab stand-in,
  not against a live GitLab.
- Review of GitLab commits, pushes and merge requests as exact objects. When policy
  requires approval for `repo.commit`, `repo.push` or `merge_requests.create` on a GitLab
  connection, the reviewer sees the project by path, numeric id and instance, the branches
  and the diff, confirms the exact commit or tree, and the approval is used once (a
  version 2 proposal, ADR 0020). For a run from a GitLab queue the proposal is also bound
  to that attempt. A merge request is created by project id and read back; a source or
  target branch that moved leaves the approval unused. Approving opens a merge request and
  never merges it. Checked with real Git repositories, PostgreSQL, the worker binary, a
  browser at 1280 and 360 pixels and a GitLab stand-in, not against a live GitLab.
- Write receipts and delivery verification for GitLab (#698). Every GitLab push and merge
  request, reviewed or allowed by policy, is recorded with the project's numeric id, branch
  and commit before it is sent, and confirmed once from what the instance answers by id. A
  lost answer leaves the write unconfirmed and nothing is retried. When a run under a
  completion policy ends, ORBIT reads the project, branch, merge requests and closing
  issues from the bound instance with `GET` requests by project id and compares them with
  the receipts; `GET /api/v1/team-runs/{id}/delivery` and `POST …/delivery/verify` now
  answer for GitLab runs. The delivery result shows each requirement and stays
  `unverified`: this was checked with real Git repositories, PostgreSQL, the worker binary
  and a GitLab stand-in, not against a live GitLab. See
  [ADR 0019](docs/decisions/0019-github-completion.md#write-receipts-and-reading-the-delivery-back-698).
  **Upgrade:** upgrade the API and the workers together. A worker with this change refuses
  its GitLab pushes and merge requests when the API cannot record them; an older worker
  writes without receipts and an approved write is then reported as unconfirmed.
- Recovery for GitLab queue items. A GitLab run with a completion policy holds its
  item from its first recorded push or merge request, and Run, Retry, Requeue, Run
  again and the dispatcher are refused until the attempt is resolved. The recovery
  view shows what GitLab holds, read by project id, in GitLab's words (#702).
- **Close the attempt**: a person with manage access to the team records that they
  dealt with what an attempt left on GitHub or GitLab. ORBIT verifies nothing and
  writes nothing, and the item does not start again unless the code host later
  shows that nothing of the attempt is there. API: `kind: "closed"` on
  `POST …/recovery/resolve`; new holds `operator_closed` and `write_unrecorded`;
  `RecoveryView.unrecordedWrites` (#702).
- **Readiness** for a team with a GitHub or GitLab work source: before work starts,
  the team page says which instance the connection names, what the code host lets
  the credential do, which tool each required check needs, which worker may take the
  work and what to change when one may not. API:
  `GET /api/v1/agent-teams/{id}/readiness` (#703).
- Workers report where a code-host credential is within their agent's reach (a token
  variable, a netrc file, stored Git credentials, an SSH key, a `gh` or `glab` login),
  by name or path, and declare per code host whether they keep it out of reach.
  Workers shows both. API: `guarantees` and `isolation` on a worker,
  `requiredGuarantees` and `workerGuarantees` on an execution (#703).
- **Read a GitLab issue** on Start work: one read of an issue on the instance a GitLab
  connection points at, with an Observe agent and a mock worker.
  `POST /api/v1/github-preview` takes `codeHost: "gitlab"` (#703).
- `cargo` is a tool workers report and agents and skills can require (#703).
- **Provider conformance**: one scenario table runs against stand-ins of GitHub and
  GitLab with the same code (`scripts/review/conformance.cjs`, part of the Review
  journey) and one rule table runs over every code host
  (`crates/orbit-domain/tests/provider_conformance.rs`). The same evidence gets the
  same decision on both; a GitLab result stays capped at `unverified` until a live
  instance is exercised. See `docs/development/provider-conformance.md` (#704).
- The export boundary of the disconnected Kubernetes profile is adopted: raw logs, prompts, source, credentials, the site's layout and incident records stay inside, and only a redacted summary of a test may leave, after the owner of the site approved it. `node scripts/offline-bom.mjs summary <file>` checks a summary against the boundary and refuses what does not belong in it (#705). Nothing has been observed on a site yet. See [Disconnected Kubernetes profile](docs/development/disconnected-kubernetes.md).
- An inventory and a reference profile for running ORBIT on a Kubernetes cluster with no
  route to the internet: every image, pinned component, build input and network
  dependency, each classed as bundled, internal, disabled or blocking with an owner and a
  test, plus example chart values with placeholder hosts. The profile is defined and
  rendered in CI; it has not been run on a disconnected cluster, and the rows marked blocking
  must be closed first (#705). See
  [Disconnected Kubernetes profile](docs/development/disconnected-kubernetes.md).
- **Offline bundle**: `scripts/offline-bundle.mjs` exports the images, chart, inventory, SBOM,
  provenance and checksums of the disconnected profile. It also verifies them with no network
  and imports them into a site registry, refusing a changed file, an image whose content is not
  its digest or platform, the tags `latest`, `dev`, `edge` and `main`, and an image outside
  the bundle. The chart can pin every
  image by digest (`<component>.digest`, `images.requireDigest`). With
  `images.allowedPrefixes`, the launcher's admission policy refuses worker images from anywhere
  else. The NATS pod now takes `imagePullSecrets`. When `ORBIT_IMAGE_TAG` is unset, the API
  falls back to its own release version instead of `latest` (#706).
- Disconnected network policy (#707):
  - **Allowlist mode:** `outbound.mode: allowlist` (`ORBIT_OUTBOUND_MODE`) lets ORBIT's
    requests reach only the hosts in `outbound.allowedHosts`, in the API and in every
    worker.
  - **Save-time refusals:** connections and providers that would use a host off the
    list, their public default included, are refused when saved.
  - **Git:** clones and pushes are checked first, and git follows no redirect.
  - **Launcher:** it hands the policy to every worker it starts, and a worker profile
    cannot override it.
  - **Chart:** it refuses allowlist mode without NetworkPolicy, with an empty list, or
    with a worker rule for every address. `networkPolicy.dns.to` limits DNS to named
    resolvers, and `networkPolicy.launcher` and `networkPolicy.web` add egress policies.
  - **Open mode:** this remains the default and is unchanged.
- Pi on internal inference (#708):
  - **Offline switches:** Pi runs set `PI_SKIP_VERSION_CHECK=1` and `PI_TELEMETRY=0` as
    well as `PI_OFFLINE=1`, after the operator's environment, so a profile or agent cannot
    turn them off.
  - **Model limits:** for a platform provider, Pi's model file carries the provider's
    context and output limits.
  - **Helpers:** the Pi Dockerfile installs `fd-find`. Without it, Pi's `find` tool downloads
    `fd` from GitHub on first use, or fails in offline mode.
  - **Local check:** `scripts/review/offline-pi/run.sh` runs the real Pi from a worker
    image on a network with no route out and records every lookup and connection. The
    disconnected Kubernetes page gives the result for Pi 1.5.2.
- A work contract for work that is not a change in a repository: reports,
  investigations and approved recoveries, with typed goals, platform evaluators and
  declared support ([ADR 0023](docs/decisions/0023-work-contracts.md), #737). Nothing
  runs one yet. A run that carries one starts no step, is not run again and
  completes nothing; it is not read as a run without a policy. **Upgrade:** every API replica and worker must run this release or a later
  one before a release that writes work contracts is installed.
- Owned responsibilities: a named duty with an owner, the agent or team that acts,
  scoped resources, a goal, permitted actions, a cadence, budgets, escalation and
  retention, under `/api/v1/responsibilities`
  ([ADR 0025](docs/decisions/0025-owned-responsibilities.md), #738). Versions are
  never changed, each occurrence keeps the version it froze, and what the owner may
  do is checked again for every occurrence. Occurrences are recorded and **not run**
  in this release; budgets, escalation and retention are stored and not enforced.
- A task can be asked for once, without a standing responsibility (#739):
  `POST /api/v1/work` with a key and a task request. The request is frozen with the
  work, the same key and request is the same work, and what the requester may do is
  checked again when an attempt starts. `GET /api/v1/work` and `/api/v1/work/{id}`
  show work whatever started it, with `cancel`, `reconcile` and `reopen` beside
  them. This build takes one kind of task: a report by one agent whose evidence is
  a delivered output. Migration 0107 adds two nullable columns to `work_items`.
- Items of a team's queue have a record in the work ledger (#739). `GET
  /api/v1/work` lists them beside other work, with their attempts (the team runs)
  and transitions; the record follows the queue within five seconds. The queue
  runs its items exactly as before and none of its rows change. Cancel, reconcile
  and reopen under `/api/v1/work` are refused for such a record (409): steer the
  item in its queue. Items that ended more than an hour before the upgrade get no
  record. Migration `0110` adds `work_items.queue_item_id` and three partial
  indexes on `team_queue_items`; no column or row of that table changes.
  Upgrade every API replica before steering work under `/api/v1/work`: an older
  replica does not refuse those controls for queue work. See ADR 0026.
- A responsibility's report now runs (#739, [ADR 0026](docs/decisions/0026-work-ledger.md)):
  a report on a cadence, done by one agent, whose only evidence is
  `output_delivered.v1`, is queued in the work ledger, started as an ordinary
  execution and completed only when the control plane delivered its output and the
  receiver answered. The run is given only the connections and read capabilities
  its contract names, at an autonomy level that denies writes; this is applied by
  the API for every worker version. It does not limit the harness's own tools on
  the worker. All other work, including a team's and a report that requires
  `artifact_stored.v1`, is still admitted and refused with
  `work_contracts_not_run`. Idempotency keys starting with `work:` are now
  reserved.
  An API replica from before this release does not serve these runs: they carry
  a requirement only this release's API credits and wait in the queue during a
  rolling upgrade or after a rollback.
- Work whose actor is a team runs (#739). A responsibility or a one-off request
  that names a team starts one run of that team for each attempt; every step is
  held to the work contract, and the work is completed when an output of the team
  delivered the successful run. The team needs an enabled output of its own for
  `succeeded` runs, or the work is refused before anything runs. While the team
  runs something else its work waits. `minutesPerAttempt` covers the whole run,
  including a step that waits for a person. Migration `0114` makes the database
  refuse a team run that carries a work contract unless it is shut to earlier
  releases, and any step of such a run without the contract.
  Only a pipeline team is run; a native team and a team with a workflow are
  refused at start. On upgrade, existing responsibilities whose actor is a team
  stop being skipped and start running on their next occurrence: give the team
  an output first, or each occurrence fails with that reason.
- Work of a responsibility can be cancelled, reconciled and reopened over HTTP
  (#739): `POST /api/v1/responsibilities/{id}/work/{workId}/cancel`,
  `/reconcile` and `/reopen`, for whoever may change the responsibility. Cancelling
  work under attempt stops its run. Uncertain work is released only by a
  reconciliation with a stated reason, and not while its last run is still going.
  Reopened work starts a new run.
- One ledger for work ([ADR 0026](docs/decisions/0026-work-ledger.md), #739): an
  occurrence of a responsibility that passes its checks is admitted as work, once
  for each tenant, source, resource and occurrence, and shown with its transitions
  under `/api/v1/responsibilities/{id}/work`. The work is closed as refused with
  `work_contracts_not_run`: it is **not run** in this release. Claims, leases,
  handoff, retry, cancellation and reconciling uncertain attempts are in the store
  and tested, and nothing calls them yet. Manual runs, schedules and GitHub and
  GitLab queue items are unchanged.
- A workflow step can declare typed artifacts (`artifacts: [{ name, kind }]`),
  store them with the `store_artifact` tool and hand references to the next steps,
  which read them with `read_artifact` (#740, ADR 0029). A step reads only what the
  steps directly before it handed over, and a step that finishes without its
  declared artifacts is not routed on. **Upgrade:** bring every API replica and
  worker to this version before saving a team that declares artifacts.
- A running execution can store typed artifacts: finding sets, inventories,
  reports, plans and verification results (#740, ADR 0029). The control plane
  binds each to the execution, agent, team step and work that produced it, keeps
  a SHA-256 of the stored bytes, and never changes it. New: the worker route
  `POST /api/v1/worker/executions/{id}/artifacts`, `GET
  /api/v1/executions/{id}/artifacts`, `GET /api/v1/artifacts/{id}` and `POST
  /api/v1/artifacts/{id}/revoke`. Migration `0116`. No harness tool stores
  artifacts yet, and steps do not receive them.
- Whether an attempt of work met its contract is now a stored decision (#741,
  ADR 0028). For a delivered report, by an agent or a team, the control plane
  decides from its own delivery records, keeps the decision with the facts it
  read and the ones it set aside, and never changes it. `GET /api/v1/work/{id}`
  and a responsibility's work return `decisions`. Migration `0115` adds
  `work_decisions`. Work settled before the upgrade has no decision.
- **Access → People** lists everyone in the organization with their role, access teams,
  status and seat usage. Owners and Admins can **Add person** before their first sign-in
  (`POST /api/v1/users`; with OIDC the first sign-in links by verified email) and
  **Deactivate** or **Reactivate** people (`POST /api/v1/users/{id}/deactivate|reactivate`)
  without deleting anything they own. Each person has a page with their org role, team roles
  and their teams' resources. `GET /api/v1/team-memberships` returns the memberships the
  caller may see. See [People](docs/guide/people.md).
- **Access → Roles** explains the built-in roles and holds custom roles, and
  **Access → Policy** edits strict team isolation and the sign-in group mappings (IdP group
  to org role or access team), which were API-only.
- **Your account** (`/account`, from the user menu) holds your account details, your API
  tokens and sign out.
- OpenCode can run as a long-running harness instance: with `ORBIT_WORKER_INSTANCES=true`
  a continuous runtime's runs become turns on one `opencode serve` process and session
  instead of one process per run. Tested against OpenCode 2.3.0 with a scripted model
  (#88). See [the runtime contract](docs/architecture/runtime-contract.md#opencode-instances).
  **Upgrade:** a worker that already sets `ORBIT_WORKER_INSTANCES=true` now runs its
  OpenCode runtimes this way, without falling back to a process per run. The harness
  settings `extraArgs`, `standalone` and `debugLogs` are not used on an instance, and
  harness-managed providers have not been tested on one; unset the variable to keep
  the previous behaviour.

### Changed

- Rust toolchain 1.100.1, and `gh` 2.107.0 and `glab` 1.138.0 in the OpenCode and Pi
  worker images (#546).
- A workflow step that finishes without an outcome no longer fails the run where no
  line handles its failure (#610). The step shows **Needs attention** and the run
  waits up to 24 hours for a person to choose the outcome or run the step again
  (`POST /api/v1/team-runs/{id}/steps/{stepId}/outcome` and `/retry`, both audited).
  After that it fails as before. Steps with a "when it fails" or "always" line are
  unchanged. While a run waits, a schedule of the same team skips its ticks.
  Migration `0109` allows `reported_via = operator`. Upgrade every API replica
  together: an older one reads the new step states as failed.
- GitHub commit, push and PR approvals now require confirmation of the reviewed Git object and can be consumed only once.
- GitHub team runs with a completion policy now get a delivery result (`completed`, `incomplete`, `partial`, `validation_failed`, `rejected`, `cancelled`, `uncertain`, `pending`) with a reason, per-requirement evidence and a next action, in the run's `delivery` field, in team history and on the queue item. The done label and the completion comment are written only for `completed`; a run that succeeded without the required checks, issue link, commit or pull request now closes its item as failed. Only work that attempted no write is retried automatically. The run's own status is unchanged. Teams without a completion policy behave as before. Applies migration `0093`.
- For GitHub team runs with a completion policy, the completion comment and the labels are now synchronized as separate recorded operations. The queue item closes on the delivery result and no longer waits for GitHub. A lost answer or a failed label update no longer posts the comment twice, labels a person added are never overwritten, and an issue that could not be updated stays visible as `failed` or `needs_review` with a reason instead of closing silently after an hour. `GET /api/v1/team-runs/{id}/issue-sync` shows each operation and `POST /api/v1/team-runs/{id}/issue-sync/retry` writes only what is outstanding, without starting a run. Queue items gain `syncState`. Applies migration `0094`.
- A GitHub queue item whose run wrote to GitHub under a completion policy and did not complete is now held: Run, Retry, Requeue, the dispatcher and Run again are refused, in the database and with a 409 that says why, until an operator resolves that attempt. The queue's new **Recover** view shows what ORBIT recorded beside what GitHub holds (branch head, open and closed pull requests, the comparison, the issue update) and offers only the actions that apply. Accepting the existing pull request or confirming that nothing exists reads GitHub inside the call, needs a reason and is recorded once per attempt with the actor and what was found. `GET /api/v1/agent-teams/{team_id}/queue/{item_id}/recovery`, `POST …/recovery/refresh`, `POST …/recovery/resolve` and `POST /api/v1/team-runs/{run_id}/recovery/resolve` are new; queue items gain `recoveryHold`, `heldRunId` and `resolution`. Retries and requeues that were allowed right after such a failure now answer 409 first. Applies migration `0095`.
- One evaluator decides the delivery result for GitHub and GitLab policy runs. GitHub runs
  keep their version 1 snapshots, results and status. API clients that match on the
  delivery result should expect the new value `unverified`.
- Rollout: set a completion policy on a GitLab work source only after every API replica
  runs this release. An older replica takes such a run for one without a policy and may
  close its item as succeeded with the done label. For the same reason, finish or cancel
  GitLab policy items before rolling the API back past this release.
- Upgrade note: workers from before this release run no checks for a GitLab policy run
  (they do not know the new check plan). Upgrade the API first, then the workers. The
  migration adds nullable columns to `execution_checks`; existing rows are not rewritten.
- A GitLab `repo.commit`, `repo.push` or `merge_requests.create` approval without a review
  proposal is refused. Workers from before this release cannot ask for these approvals, so
  upgrade workers with or before the API. Such approvals that were pending before the
  upgrade can only be rejected. Calls that policy allows without approval are unchanged.
- A GitLab merge request that policy allows without approval is now created by project id
  for the commits the worker read first, and read back, like a reviewed one. A GitLab push
  without approval is confirmed by reading the branch by project id (#698).
- A GitLab policy run that wrote something without a confirmed result now ends
  `uncertain` instead of `unverified` (#698).
- After a GitLab push or merge request that failed or was not confirmed, the same run
  cannot push or open a merge request again, with or without a completion policy, as for
  GitHub writes. Inspect the project and run the work again (#698).
- A GitLab policy run whose delivery cannot be read yet shows the result `pending` until
  GitLab answers or the bounded re-reads run out; the issue gets no label before that. A
  GitLab connection without a credential is never read (#698).
- A GitLab work source with a `boardId` is refused while it is enabled, and a team stored
  with one is no longer polled. The issue list was never narrowed to the board, so such
  a team claimed issues outside it (#699). GitLab project and group sources now have
  the same dispatcher tests as GitHub, against a stand-in for the GitLab API; see
  [GitLab work sources](docs/guide/agent-teams.md#gitlab-work-sources).
  **Upgrade:** open each team that has a GitLab work source with a board, remove the
  board in Team Studio and select its issues with labels. Until then the team page
  shows why the source is not polled.
- A cancelled queue item keeps its issue while its last attempt's write to the code host is not resolved: no other team queues or claims that issue, and the item shows why (`releaseState: kept`). The issue is free again once the attempt is reconciled or the code host shows that it left nothing; an operator's closure does not free it (#700).
- An issue of a GitLab instance that two connections reach through different addresses now has one owner. ORBIT names the instance by the address GitLab reports in the issue's own link, and the poll through the second address claims nothing and says why. A GitLab issue that comes without that link is no longer claimed. Two GitLab instances that report the same address count as one: give each its own external address. Items already queued at upgrade are not covered until they end (#700).
- An issue whose repository cannot be named by a stable id is not claimed. On GitHub
  the dispatcher reads the repository once per poll before the first claim, so the
  work source's credential must be able to read the repository itself (#700).
- An issue that is listed with the claim label already on it, and that no team of the
  organization holds, is skipped and named in the team's poll note. Another
  organization or ORBIT installation may be working on it; remove the label on the
  issue if nobody is (#700).
- **Upgrade:** migration 0098 adds the owner key and release state to queue items.
  Items stored before the upgrade have no owner key and keep the earlier rule, one
  owner per connection and issue; items claimed before the upgrade keep their claim
  label when they are cancelled, as before. Replace all API replicas in one rollout:
  an older replica stores items without an owner key and writes GitHub labels as a
  list (#700).
- A GitLab run with a completion policy brings its issue up to date through recorded
  operations, as GitHub runs do: the queue item closes on the delivery result, and
  the labels follow with their own state, retries and "Update issue" repair on the
  run page. Before, the issue was updated in one pass with nothing recorded (#701).
- The completion comment on a source issue is recognised by its author as well as
  its marker. A comment that repeats the marker under another account is no longer
  taken for ORBIT's own; the operation waits with `hold` and a reason, and no second
  comment is posted. `IssueSync` has a new `hold` field (#701).
- Upgrade: replace all API replicas in one rollout. An older replica ends a GitLab
  issue operation as failed (#701).
- Every GitLab policy run that wrote now ends held, because no GitLab delivery is
  verified yet. No merge request is accepted as a delivery; resolve the attempt as
  absent or close it. The migration holds such items that ended before it (#702).
- A held item whose connection was removed can be closed instead of staying held
  without any action (#702).
- Upgrade: replace all API replicas in one rollout. An older replica does not hold
  GitLab runs and can lift a closure when it applies a run's outcome (#702).
- **Upgrade order: the API first, then the workers.** A worker's isolation declaration is now version 2, which includes the keychain test. The API credits only that version, because an older worker declares the same guarantees without having run the test. After the API is upgraded, workers of an older build get no work under a completion policy: those runs stay queued, nothing fails, and the first worker of the new build takes them. The queued run and the team's Readiness card say that the worker must be replaced. Work without a completion policy is not affected (#703).
- A worker now tests whether the operating system's keychain can be reached from the environment its harness gets, and takes no work under a completion policy when it can, or when that could not be ruled out. `gh`, `glab` and Git's keychain helpers keep logins there. A worker started from a person's desktop session on macOS, any worker on Windows outside a container, and a Linux worker with a Secret Service on its session bus are affected; readiness shows the reason. Workers in containers and under a dedicated home are not (#703).
- Work under a completion policy, on GitHub and GitLab and for read-only policies
  too, is now taken only by a worker that keeps the code host's credential out of the
  agent's reach. An older worker, a worker whose home holds a code-host login or SSH
  key, a worker with `ORBIT_WORKER_INSTANCES`, and a worker whose profile sets `allowGh` or `allowGlab` (for that code host)
  no longer take it: the run stays queued and says why. Work without a completion
  policy, and runs queued before the upgrade, are dispatched as before (#703).
- A run under a read-only completion policy is offered no write to its code host by
  the broker, whatever the agent and the connection allow (#703).
- A run under a completion policy is refused when a team environment mapping sets a
  token variable of its code host (`GH_TOKEN`, `GITHUB_TOKEN`, `GITLAB_TOKEN` and
  their variants), or when any variable carries the credential of a connection of
  that code host. The message names the variable (#703).
- A GitLab completion policy is not started on a connection without a `baseUrl`. Set
  the API URL of your instance (for gitlab.com: `https://gitlab.com/api/v4`) (#703).
- Upgrade: the API first, then the workers. Until an upgraded worker with nothing in
  reach is online, work under a completion policy waits (#703).
- Fixed checks run offline (#709):
  - **Environment:** a check gets the worker's `PATH`, its Rust toolchain store, an
    empty `HOME` and offline settings for cargo, rustup, npm, yarn, pip and uv. It gets
    nothing else.
  - **Toolchain probe:** the toolchain is probed in the exported tree first. Under rustup,
    a toolchain that would have to be installed now reports `Missing` and is never
    downloaded. Before, rustup could fetch it into the check's empty `HOME`.
  - **Toolchain store:** checks use the worker's `RUSTUP_HOME`, or its own `~/.rustup`.
  - **Web:** a `Missing` check now says the worker may have no toolchain for it.
- Retiring a responsibility now stops its running work (#738): the work is
  cancelled with the reason and its run is asked to stop. The same happens when the
  owner is disabled, loses the permission or a connection, or the agent is no
  longer active, and such a run is refused its context, credentials and Git
  proposals at once. Pausing a responsibility lets running work finish and starts
  nothing new.
- `POST /api/v1/agent-teams/{id}/runs` refuses an idempotency key that starts with
  `work:` (422). Keys of that form name the run of a piece of work in the ledger.
- Groundwork for work a team does from a responsibility (#739): a team run that
  carries a work contract is shut to API replicas from before this release, every
  step carries the contract and is narrowed to it, and the team's shared
  connections and environment mappings stop at the contract. Nothing starts such
  a run yet: a team's work is still admitted and refused. Migration `0113` adds
  `team_runs.work_advance_claimed_at`. See ADR 0026, "A team's run from a
  contract".
- Access teams moved from `/teams` to **Access → Access teams** (`/access/teams`); the old
  addresses redirect. Team roles are labelled Manager (`lead`), Contributor (`member`) and
  Read-only (`viewer`) so they no longer share names with organization roles; the API values
  are unchanged. Members' team roles can be changed in place, **Add resources** makes the
  team the owner of chosen resources, and members synced from IdP groups are marked. See
  [Access teams](docs/guide/access-teams.md).
- **Settings** is installation-only: Sign-in (formerly Single sign-on), Policies (default
  harness, change review), License and installation (formerly Platform) and Audit log.
  `#account` and `#tokens` now open `/account`, `#members` opens `/access`. See
  [Settings](docs/guide/settings.md).
- Access-team changes are audited as `access_team.created`, `access_team.updated`,
  `access_team.deleted` and `access_team.member_changed` instead of `team.*`, which Agent
  Teams also use; older entries keep `team.*`. The audit log has an **Access teams** filter.
  **Upgrade:** update audit queries or alerts that match `team.*` for access teams.
- New permission `members:write` (add, deactivate, reactivate people and change their
  role), held by Owners and Admins. It used to need `settings:write`, so Admins could not
  manage people. **Upgrade:** migration 0083 adds `members:write` to every custom role and
  API token that holds `settings:write`.
- Agent Studio offers two approval modes: "Follow the autonomy level" (`auto`) and "Ask for
  approval for every write and side effect" (`always`). `writes` is still accepted and
  behaves like `always`. See [agents](docs/guide/agents.md#autonomy).
- The sidebar and list call them **Connections** (formerly Connectors).
- Team runs accept `harness`, like executions (`harnessOverride` stays as an alias), and
  `GET /api/v1/agent-teams/{team_id}/runs` lists one team's runs.
- Harness health on the Harnesses page comes from live worker heartbeats.
- Docs: Claude Code is described as scaffolded, the default harness as installation-wide,
  the team-run rerun endpoint and missing API routes are documented, and a new
  [Harnesses](docs/guide/harnesses.md) page joins the handbook.

### Changed

- Release tags temporarily no longer wait for a committed live GitHub evidence record,
  so a release can ship while the dedicated fresh/upgrade installations are unavailable.
  The evidence validator and live evidence procedure remain, and the gate should be
  re-enabled once both journeys are available.

### Fixed

- Claude Code runs get the agent's instructions. They were written to `CLAUDE.md` in the
  workspace, which Claude Code 2.1.337 does not send to the model in a headless run; they
  are now the system prompt, and a resumed run gets the instructions of that run. The
  workspace's own `CLAUDE.md` is no longer changed (#41).
- A tool call a person approved runs in Claude Code. The policy hook treated the
  broker's answer for an approved call as a denial (#41).
- Claude Code's subagent dispatch (`Agent`) and tool search (`ToolSearch`, which loads
  ORBIT's tools) are reads for the tool policy, so agents at autonomy levels 1 and 2 can
  use subagents and read-only ORBIT tools. A run that cannot resume its session now
  reports Claude Code's reason (#41).
- Claude Code runs report the input tokens the model read. Cached input, which is almost
  all of a Claude Code prompt, was left out (#41).
- Local Compose publishes the web app and API on IPv4 loopback only. Rebuild the launcher
  and recreate Docker workers to use the project's dedicated worker network.
- Agent Studio no longer offers a per-run output token budget. No harness enforced it.
  Existing agents with `spec.resources.maxOutputTokens` remain readable, but new runs
  are blocked until you explicitly remove the cap and save a new version. Provider
  response settings are unchanged.
- Agents requesting unsupported egress restrictions now fail validation and preflight. Existing versions remain readable. Verify worker isolation before removing legacy restrictions.
- Scheduled start metrics now distinguish skipped ticks and failures. Skips preserve failure streaks and include a reason in the audit log.
- Claimed schedules survive API restarts. Recovery reconciles existing executions and team runs before processing the rest of the batch.
- Restore Claude Code broker startup, honor persisted approval deadlines and retain cancellation when a late harness failure arrives.
- Reconnect pending approvals and require operator review after interrupted GitHub pushes and PR creation.
- GitHub queue runs that stop after a refused write without a confirmed PR now record the action and fail without retrying or posting a completion comment.
- Allow repo.commit to stage source edits when generated harness files are ignored by Git.
- GitHub issue completion comments include verified pull request links from broker confirmations, even when the agent omits them.
- Archived agents no longer block connection cleanup once dependent runs finish. Removing a connection preserves shared credentials and historical versions.
- A work source poll now reads past records it cannot queue, such as pull requests carrying the label or issues already queued, instead of stopping at the first `maxItems` records. Issues are queued oldest first, and each poll is limited to 5 pages.
- A queue item taken from a work source starts only after its claim at the source is confirmed. An interrupted claim is checked against the issue at the next poll instead of starting unclaimed or being dropped, and two teams on one connection can no longer both take the same issue. Items that cannot be settled show why in the queue, with **Check again**, **Confirm claim** and **Cancel item**.
- The worker accepts GitLab projects in subgroups (`group/subgroup/project`). It refused
  them before with "repository must be owner/repo". Checkout was exercised end to end;
  push uses the same name rule and was not exercised.
- The worker's Git remote for a self-managed GitLab or GitHub Enterprise connection without
  `cloneBaseUrl` is now the host of the connection's `baseUrl`. It was the public host.
- Two agent teams created in the same millisecond no longer share a dispatcher lock.
  Before, the poll of one was skipped whenever the other was being polled (#699).
  **Upgrade:** while old and new API replicas run side by side, they do not exclude
  each other for the same team. Items stay unique per team and issue, and a claim is
  still confirmed before anything starts; a label may be written twice with the same
  result. Replace all replicas in one rollout.
- A GitLab group work source skips an issue record that does not name its project and
  says so in the poll note. Before, such a record was queued under a key shared by
  every project of the group (#699).
- An issue has one owner in an organization, whatever connection or credential reaches
  it. Before, two teams that reached the same repository through different connections
  could both claim the same issue. Ownership is recorded under the repository's stable
  id (GitLab's project id, GitHub's repository id), so a renamed repository and a
  project addressed by number are the same repository (#700).
- GitHub labels are added and removed by name. Claims and the outcome labels of runs
  without a delivery policy wrote the whole label list before, which could drop a
  label somebody added in the same moment (#700).
- Cancelling a queue item that has not run takes its claim label off the issue when
  the claim was confirmed. No other label changes. When the label cannot be removed,
  it stays, and the item says why (`releaseState`, `releaseError`) (#700).
- A GitHub claim that stopped between its two requests is finished from a fresh read
  and never repeated. Its item is kept while the claim label is on the issue (#700).
- The queue no longer shows a source issue as "pending" after its comment and its
  labels were both written. When the two updates of one run ended in the same moment,
  the state shown on the queue item was derived before the other update was visible
  and stayed `pending` although both were synchronized (#701).
- An issue operation that was just planned or retried could be taken by the scheduled
  pass of another API replica before the caller attempted it, so the caller reported
  it as still pending. A new plan and an operator's retry are now the caller's for
  the first minute (#701).
- An operator's closure of a held queue item is no longer replaced by the hold when the outcome pass applies the run's result at the same moment. The item kept its earlier hold with no resolution, and could not be closed again.
- The recovery view no longer shows "None at the last read" or "Not on GitHub" for a
  branch and its pull requests when the last read of the code host failed. It says
  that they are not known (#702).
- Pi with a platform provider now always uses the provider's model. A model named in the
  agent's Pi settings used to replace the model id sent to the provider's endpoint (#708).
- A key set in the operator's environment no longer reaches Pi when the platform provider
  has none (#708).
- When an ORBIT model provider has no API key, a Pi run now says to set the provider's key
  (any value works for an endpoint that does not check one). It no longer tells the
  operator to give the worker Pi credentials (#708).
- A run from a work contract could be claimed, without being narrowed to the
  contract, by an API replica of release 0.41.1 or earlier during a rolling
  upgrade: those releases read no requirement on an execution, and the gate added
  with report runs relied on one. No release contained report runs. The limit is
  now in the database (migration `0111`): only a claim that writes
  `executions.narrowing_claimed_at` takes such a run out of the queue, and an
  earlier release leaves it queued. A run this release claimed is also refused
  on every execution route of an earlier replica (migration `0112`): for such a
  run `executions.worker_token_id` holds a value no token has, and the claiming
  token is kept in `contract_worker_token_id`. During a rolling upgrade from
  0.41.1 a report run whose calls reach the earlier replica can fail and use up
  the occurrence's attempts; it is not served without the narrowing. The worker
  now sends a `running` or `complete` report again after a 404. See ADR 0026, "What the
  run is given".
- A work record left `uncertain` by a team queue item that no longer exists (the
  item was removed, or its team deleted, while it was held) can be closed:
  `POST /api/v1/work/{id}/reconcile` is accepted for it. Before, every control was
  refused and the record stayed uncertain for good (#739).
- A delivery that is given up because its last send never reported back no longer
  keeps the answer of an earlier send (#741). Its `response_status` is cleared, and
  the completion decision records it as uncertain, not as a refusal.
- Every user now joins the organization's Default access team when created (owners and
  admins as lead, others as member), so a new operator or viewer sees Default-owned
  resources under strict team isolation. **Upgrade:** migration 0082 adds users who are in
  no access team at all; someone already placed in another team is left alone. See [access teams](docs/guide/access-teams.md).
- A harness-managed provider can be named in `spec.model.provider` by its ORBIT name or by
  the harness's own provider id; the harness receives its own id, the provider's default
  model when the agent sets none, and its credential. A disabled one is refused. See
  [providers](docs/guide/providers.md#harness-managed-providers-in-an-agent).
- The run prompt leaves out the "Input data" block when a run has no payload, so models
  follow the run instruction instead of answering that the input is empty.
- A request body that does not decode is a 422 whose `details` name the field
  (`spec.connectors[0]`) and serde's reason, instead of a bare "invalid fields".
- Compose: worker profiles launched from the local stack use the locally built `:dev`
  images instead of pulling published ones ([local setup](docs/development/local.md)).
- Members with `agents:write` who may use an agent or skill can propose a change to it;
  deciding still needs manage access and `approvals:decide`.
- Approvals show who decided them (`decidedByEmail`).
- Web app: list toolbars and segmented filters wrap or scroll instead of clipping on narrow
  screens, role menus keep a fixed order and the SSO default role never offers Owner, and
  assorted wording and layout fixes across lists, run pages and Studio forms.
- Two first sign-ins of the same OIDC identity at the same moment (two tabs, or two
  API replicas) both succeed as the same user. Before, the slower one could be refused
  with "this email is already linked to another sign-in identity".
- Work source polls (#699 follow-up):
  - A poll asked for now waits while another poll holds the team's lock, instead of
    returning without polling.
  - Holding the lock, a poll reads the team again and decides from that row, so a
    scheduled pass no longer polls a team another poll has just finished, or scans from a
    stale page.
- The worker profile editor closes after Save or Cancel even when the section in the
  address bar was changed by hand while it was open. Before, the profile was saved but
  the editor stayed open on another section.

### Security

- The Claude Code policy hook can no longer be switched off from the workspace. The
  adapter wrote the hook to the workspace's `.claude/settings.json`; on Claude Code
  2.1.337 a `.claude/settings.local.json` with `disableAllHooks` turned it off, a
  workspace `.mcp.json` had its commands started and a workspace hook ran its command.
  The hook, the ORBIT MCP bridge and the instructions are now passed on the command
  line, and Claude Code reads no settings file and no other MCP configuration. The
  broker token is no longer written to a workspace file (#41).
- Claude Code's own permission mode never approves a tool call. `acceptEdits`, `auto`
  and `dontAsk` run as `default`, so ORBIT's policy hook decides every call from the
  agent's autonomy level, approval mode and tool policies; `plan` still makes Claude
  Code refuse writes itself. `extraArgs` accepts only flags that cannot change where
  settings, hooks or permissions come from (#41).
- The Claude Code policy hook blocks the tool when it fails. A broker that could not be
  reached, a missing broker URL or token, or unreadable hook input made the hook exit
  with a plain error, which Claude Code does not treat as a block; it now exits with the
  blocking code, its timeout outlasts an approval, and the hook entry sets
  `onFailure: "block"` for a hook that cannot start, crashes or times out. The adapter
  refuses a Claude Code CLI older than 2.1.337, the version it was tested with (a CLI
  before 2.1.295 ignores that setting) (#41).
- The worker profile's web search and web fetch switches apply to Claude Code: a tool
  that is off does not exist for the run or its subagents (#41).
- In a Claude Code run, a tool ORBIT does not know by name needs an approval even at
  autonomy level 4 with approval mode `auto`, until an allow tool policy names it (a
  rule without a tool name, such as "allow everything", does not count). A tool
  that a newer Claude Code version adds therefore does not run unasked (#41). See
  [Tool policies](docs/guide/tool-policies.md).
- The session a Claude Code run resumes can no longer be read as a command-line flag.
  The value, which a caller can set with `sessionRef` on a new execution, was passed as
  an argument of its own after `--resume`; the CLI reads one that starts with `-` as a
  flag, which could add a second `--settings`. It is now one argument and must be a
  session id (#41).
- Native OpenCode subagents repeat the worker profile's Web Search and WebFetch denials
  in their own permission rules, so a subagent's `*` allow cannot re-open a web tool
  the profile forbids (#451).
- `Debug` output no longer contains a literal environment-mapping value or the worker
  token (`EnvMapping`, `WorkerConfig`), like the other secret-carrying worker types (#451).
- `ecdsa` is updated to 0.17.1 (RUSTSEC-2026-0675: P-521 prehash signing reused its
  nonce). ORBIT reaches the crate through `jsonwebtoken`, and nothing in its code
  names P-521 or ES512. The update is in `Cargo.lock` only.
- OpenCode: a `fetch` made by code that the `execute` tool runs is now decided by the
  tool broker like the `webfetch` tool, and anything but `GET` or `HEAD` is refused. On
  a worker that allows web fetch such a request used to go out without a policy check,
  with any method, also for an agent at autonomy level 1 or 2. Workers that do not
  allow web fetch were not affected: OpenCode refuses the request there. See
  [the runtime contract](docs/architecture/runtime-contract.md#tool-policy-layer).
  **Upgrade:** on a worker that allows web fetch, an OpenCode agent whose code used
  `fetch` to send data (`POST`, `PUT`, `PATCH`, `DELETE`) now gets an error for that
  call at every autonomy level; reads need the same autonomy or approval as the
  `webfetch` tool.
- OpenCode: an execution no longer goes on when OpenCode did not load ORBIT's policy
  plugin. OpenCode skips a plugin that fails to load and says nothing, so the agent's
  tools ran without any policy check and the execution could still succeed. A
  long-running instance now asks OpenCode before its first prompt and before every
  turn; an on-demand execution starts OpenCode once before the run to see that the
  plugin loads. When the plugin does not load, the execution fails before a model is
  asked. A plugin that loads then but is missing in the on-demand run itself is only
  reported: that run is stopped and fails, after tool calls may have run. See
  [the runtime contract](docs/architecture/runtime-contract.md#tool-policy-layer) for
  what this does not cover.
  **Upgrade:** every on-demand OpenCode execution starts OpenCode one more time (0.4 to
  0.5 s with OpenCode 2.3.0). A worker whose OpenCode build does not load the plugin now
  fails its OpenCode executions with a `protocol` error instead of running them
  unchecked.

## [0.41.1] - 2026-12-11

### Fixed

- Scaffolded harnesses can now start executions for real-harness testing; only disabled
  and planned harnesses remain blocked. Claude Code stays marked scaffolded until its
  policy/approval/resume matrix passes.

## [0.41.0] - 2026-12-10

### Added

- Add `orbit-worker-claude`, pinned to Claude Code 2.1.337, and let Agent Studio and
  worker profiles select scaffolded harnesses (with their status shown) so Claude Code can
  be tested end to end. The adapter remains scaffolded until the real-harness policy and
  resume matrix passes.

### Security

- Update `lettre` to 0.11.26 for the RUSTSEC-2026-0665 through 0669 SMTP and header
  injection advisories.

## [0.40.0] - 2026-12-10

### Added

- Reusable environment mappings accept a write-only literal **Value** source in addition
  to a connection or stored secret. Responses expose `hasValue` instead of the value, and
  editing without typing a new value keeps the stored one.
- A terminal standalone agent execution has **Follow up**: ask a new question with the
  previous output in `payload.previousOutput` and resume the harness session when the
  agent supports it. Team-step executions keep the team-run action.

## [0.39.0] - 2026-12-09

### Added

- Agents and Agent Teams can be published as inbound A2A servers (#424): Agent Cards at
  canonical and `/invoke` URLs, JSON-RPC `message/send`, `tasks/get`, `tasks/cancel`,
  idempotent `messageId`, task status/output mapping and caller-principal access control.
  `A2A-Version` negotiates 0.3.0/1.0.0, `message/stream` and `tasks/resubscribe` provide SSE
  task snapshots, and agent `contextId` resumes the latest recorded harness session. Push
  notifications and an outbound A2A client remain out of scope.

## [0.38.0] - 2026-12-09

### Added

- `GET /api/v1/agents` filters by `team` (an id or `none`), `visibility` and
  `attention=true` (a run awaits approval, or the latest run failed or timed out), and `q`
  now matches every word against the name, description, slug and harness. Each agent
  carries `activity`: last run, running and awaiting-approval counts, and the next
  scheduled trigger. `GET /api/v1/agents/counts` returns per-status and attention counts
  for the same filters.
- Claude Code headless adapter (scaffolded): `claude -p` stream-json execution, session
  resume, usage/error mapping, and a `PreToolUse` hook that sends every native tool through
  the worker broker `/policy`. `bypassPermissions` is rejected and hook failures deny the
  tool. A pinned real-harness test and worker image remain before it is marked available
  (#41).
- `GET /api/v1/connections/usage` lists the agents, agent teams, environment mappings and
  worker profiles that use each connection (the same ones that block removal), naming only
  those the caller may see and counting the rest. A failed connection test now keeps its
  reason as `lastCheckMessage` until a test passes, and each connector reports `agentTools`.
- API: `GET /api/v1/providers/{id}`, `GET /api/v1/providers/{id}/usage`, `lastTest` on
  providers, and `?saveModels=false` on `POST /api/v1/providers/{id}/test` to test without
  replacing the stored model list.
- An opt-in OrbStack test environment for macOS, each piece with one `make` command:
  OpenCode and Pi workers in containers (`make harnesses-up`), a fake GitHub, GitLab,
  Telegram, X and webhook service (`make fakes-up`), and ORBIT on OrbStack's built-in
  Kubernetes using local images (`make k8s-up`). See
  [the OrbStack guide](docs/development/orbstack.md).
- The OpenCode and Pi worker images build natively on arm64. The OpenCode, `gh` and
  `glab` binaries are now checksum-pinned for both amd64 and arm64.
- Terminal agent team runs can be repeated from the run page. **Run again** creates a
  fresh run from the original task, payload and definition snapshot, re-checks team access,
  and records `rerunOf`. Active runs return 409, and `autoApprove` survives only for
  callers with `approvals:decide`.
- The worker editor can add approval rules for infrastructure tools in one click: an
  org-wide `require_approval` tool policy per tool, scoped to `bash`, that asks before
  `kubectl`, `helm` or `tofu` commands that change resources. ADR 0018 is now accepted.
- Worker profiles can add pinned command-line tools from a catalog: `yq`, and, where the
  installer allows infrastructure tools, `kubectl`, `helm` and `tofu`
  (`GET /api/v1/worker-tools`, profile field `tools`, a picker under Permissions). The
  launcher copies them from the new `orbit-worker-tools` image into a read-only
  `/opt/orbit/bin` (an init container on Kubernetes, a shared volume on Docker); the
  worker stays non-root. Allow them with `launcher.tools.allowed` (`ORBIT_WORKER_TOOLS`,
  default `utility`); adding an infrastructure tool to a profile takes an Owner or Admin.
  Design: [ADR 0018](docs/decisions/0018-worker-tool-palette.md).
- Workers report the command-line tools they find on their `PATH` (`git`, `curl`, `gh`,
  `glab`, `rg`, `jq`, `yq`, `nc`, `kubectl`, `helm`, `tofu`, `python3`, `node`) and their
  versions on every heartbeat, and **Live workers** lists them. The report is
  informational; claims do not depend on it yet. The OpenCode and Pi worker images now
  include `jq`, `nc` (OpenBSD netcat) and `rg` (ripgrep). Design:
  [ADR 0018](docs/decisions/0018-worker-tool-palette.md).
- Agents and skills can name the command-line tools they need (`spec.requiredTools`, skill
  `requiredTools`, SKILL.md `metadata.orbit-requires-tools`), with pickers in Agent and
  Skill Studio. A run stores the tools it needs when it is created, and only a worker that
  reported all of them claims it; a worker that reports none (an older version) claims only
  runs that need none. A queued run says which tools its workers lack, and the worker
  editor warns when the profile's skills or agents need a tool it does not add.
  Design: [ADR 0018](docs/decisions/0018-worker-tool-palette.md).
- An archived worker launch can be restored: `POST /api/v1/worker-launches/{id}/unarchive`,
  and **Restore** on the Archived view of the Workers page. "Archive all ended" archives
  every ended launch in one step.
- `GET /api/v1/worker-profiles/auth-secrets` returns the auth secret name patterns this
  installation allows and the names already in use. The profile editor shows them under
  the auth secret field and suggests them while you type.

### Changed

- Bulk agent delete (`POST /api/v1/agents/bulk/delete`) now deletes only archived agents;
  any other agent is refused with `conflict` ("archive it before deleting it permanently"),
  matching the single-agent action in the web app. **Upgrade:** scripts that bulk-delete
  active, draft or paused agents must archive them first (`POST /api/v1/agents/bulk/archive`).
- The Agents list shows what each agent is doing: its last run (linked), runs in progress or
  waiting for approval, and the next scheduled run, with a **Needs attention** filter. Filters
  and a new sort (name, recently updated, last run) are kept in the URL and applied by the
  API, so counts cover every agent, not just the loaded ones. Import is one menu (ORBIT file
  or OpenCode agent), the Organization access badge is no longer green, and the bulk bar sits
  at the bottom of the list instead of pushing rows down.
- Connectors list: expired and revoked connections show as Blocked and sort first by
  default (Needs attention), followed by failed checks with their reason and connections
  without a credential. Rows show **Used by**, capabilities counted riskiest first with
  undescribed ones as "unknown effect" instead of read only, and one wording for effects.
  Search, status, team, access and sort are kept in the URL, team and access sit behind a
  Filters button, and bulk access changes only touch rows in view. The catalogue folds into
  **Connect another service** once you have a connection and marks Telegram and webhook as
  having no agent tools yet. A connection page shows **Used by** and why the last check
  failed. Stacked list rows on phones now align to the top.
- Model providers: the status column now reports the last connection test (**Reachable**,
  **Test failed** with the reason, **Not tested**), stored with the provider instead of in the
  browser session; **Test connection** only reports, and taking over the endpoint's model list
  is a separate, confirmed step (**Use these models**, **Import model list**). Filters live in
  the page address, form problems are shown on their fields, the provider page lists what uses
  it, and disabling a provider that is in use asks first. Team and access controls appear only
  with a license for them. See [Providers and models](docs/guide/providers.md).
- Skills list: Status now shows a skill's health (Needs description, Ready, Not used) instead
  of repeating its usage, and In use / Not used are only shown once usage has loaded, so a
  skill in use is never listed as unused. Search, filters and a new sort (Name, Recently
  updated, Most used) are kept in the URL, so they survive the back button. Team and access
  filters moved behind a Filters button, the filter counts follow the other active filters,
  one Reset filters clears them all, and Used by links to each agent, team or worker profile.
  Skills are listed by name regardless of case, the bulk delete confirmation says why a skill
  cannot be deleted, and selected rows are highlighted.
- The worker profile editor checks values as you type, using the API's own rules: resource
  quantities (with presets and unit pickers, and requests not above limits), image names
  without a tag, tags, harness auth Secret names, and environment variable names. When the
  API still rejects a save, its message appears on the field instead of in a toast. The
  harness list comes from the harness registry, Kubernetes profiles can no longer pick the
  per-execution Docker driver, and OpenCode tool permissions are a table of allow, ask or
  deny per tool instead of raw JSON. See [Worker profiles](docs/guide/worker-profiles.md).
- The Workers page says more about what went wrong and where. A profile row shows when its
  last launch failed, with a link to the logs, and counts workers you started by hand. A
  launch error reads as one sentence with the launcher's own output behind a disclosure, the
  Launches switch shows how many launches each view holds, and Stop asks before stopping a
  worker. The logs dialog can refresh and copy. In the profile editor, Cancel and the
  browser's Back button ask before discarding changes, the error summary names each field
  and focus moves to it, Cmd/Ctrl+S saves, and a profile pinned to a tag such as `latest`
  is no longer flagged as "Update available".
- The Workers page ties running workers to their profile. Each profile card lists its
  running launches with status, heartbeat, **Logs** and **Stop**; the separate launches
  list is now "Launch history" and holds only ended launches. The button that opens the
  editor reads "New worker profile".
- The profile editor has six sections instead of seven: the harness auth secret moved into
  Runtime. Agents and skills use the same searchable picker.
- A field's hint stays visible under its error message, and small segmented controls are
  32px high.

### Fixed

- Saving a worker profile now sends one source per inline environment variable (a
  connection or a stored secret), and no longer drops a stored secret reference the editor
  does not show.
- A failed worker launch now raises the alarm on the Workers page from the Active view; it
  was only read from a list that never contained failures. Switching a profile's harness no
  longer carries the previous harness's auth secret along, a new profile no longer reports
  an issue before anything was typed, and a relaunch that fails after a save is reported as
  a failed relaunch, not a failed save.

## [0.37.0] - 2026-12-08

### Added

- Agent teams support schedule triggers, like agents. The team editor has a Triggers
  section; the scheduler starts a normal team run, skips while a run is active, and
  re-checks the team owner's access before firing. Webhook and event team triggers remain
  a later slice.

## [0.36.0] - 2026-12-08

### Added

- Version history and change review for agents and skills (#86): compare any two
  versions side by side, restore an earlier version (appended as a new version), keep
  skill versions, and propose changes for review. Owners can require review for changes
  made with API tokens or for all changes; approval is refused once the agent or skill
  moved past the proposal's base version, so a proposal never overwrites a newer change.
  New **Changes** page, endpoints under `/api/v1/change-proposals` and
  `/api/v1/settings/change-review`, and `pendingChanges` on the dashboard summary. See
  [Versions and change review](docs/guide/change-review.md).
- Workers can keep one long-running harness instance per continuous runtime and run its
  executions as turns, with tool calls scoped to the turn in progress (#88). Off by
  default (`ORBIT_WORKER_INSTANCES=true`), mock harness only, and without a lease between
  workers yet. See [the runtime contract](docs/architecture/runtime-contract.md#how-the-worker-owns-an-instance).
- `orbit-mcp` operator mode (`ORBIT_MCP_MODE=operator`): `executions_start`,
  `executions_cancel`, `team_runs_start` and `team_runs_cancel`, with idempotency keys and
  the API's permission, autonomy, approval and audit rules. Read-only stays the default
  ([#425](https://github.com/opsifyhq/orbit/issues/425)).
- `orbit-mcp http`: stateless Streamable HTTP transport that forwards each caller's bearer
  token, and an opt-in Helm deployment (`mcp.enabled`, `mcp.ingress`). The binary now ships
  in the `orbit-api` image.
- Starting a team run accepts an `Idempotency-Key` header or `idempotencyKey` field; a
  repeat returns the first run with `200`.
- Audit entries record the API token (`tokenId`) and the client the caller reported
  (`client`, from `User-Agent`).

### Changed

- Saving a skill without changes no longer increases its version, and
  `PATCH /api/v1/skills/{id}` accepts `expectedVersion` to refuse a save based on an older
  version (#86).
- `orbit-mcp` tool names use underscores (`agents_list` instead of `agents.list`) because
  some clients and model APIs reject dots. **Upgrade:** update any client configuration
  or prompt that names the old tools. Lists now default to 20 items, results are capped
  at 64 KiB, API errors are reduced to code, message and request id, and the server
  negotiates MCP revisions 2024-11-05 to 2025-11-25.

### Security

- Update `serde_json` to 1.0.157 for RUSTSEC-2026-0649 (unvalidated `RawValue` from a map)
  and RUSTSEC-2026-0650 (stack overflow parsing untrusted `Value`).

## [0.35.0] - 2026-12-07

### Added

- The Helm chart emits an API egress NetworkPolicy and accepts
  `networkPolicy.api.extraEgress`, so a namespace default-deny can allow the connection
  test to reach an on-premises Exchange or Git server. DNS and the bundled database,
  NATS and launcher are always allowed; extra rules are additive.
- The Kubernetes connector can read StatefulSets, ConfigMaps, Roles, RoleBindings and
  Secrets. `secrets.list` strips secret data; `secrets.get` returns one explicitly granted
  Secret to the agent, and its payload is redacted from execution events. The connection
  resource allowlist applies to every new capability.
- Workers report their build version and broker connectors on heartbeat and claim. The API
  only gives a run to a worker that supports every connector bound by the agent, so an old
  worker cannot claim an Exchange run without Exchange tools.
- The Workers page shows version, connector support and the owning token/profile, marks
  legacy, outdated and unmanaged workers, and can revoke a worker token.
- Execution details show the worker version that ran the execution.

### Changed

- Agent Studio edits the run timeout in minutes, defaulting to 5 minutes. The API and
  stored spec keep `timeoutSeconds`, so existing definitions and imports are unchanged.
- The execution timeline now shows which tools the worker broker made available, and
  normalises old "GitHub tools" broker events to "connector tools".
- Worker tokens issued through the API now expire after 90 days by default, configurable
  with `ORBIT_WORKER_TOKEN_TTL_DAYS` (1–3650). Existing non-revoked tokens without an
  expiry get one 90-day expiry at migration time.

### Fixed

- EWS `mail.send`, `mail.reply` and `mail.forward` accept a successful `CreateItem`
  response even when Exchange omits the sent item id, and read ItemId directly under
  `Items`. A successful send no longer reports "EWS did not confirm the send".
- "Fetch from the endpoint" now replaces an existing provider model catalog instead of
  only filling an empty list, and moves the default model when the old one disappeared.

## [0.34.0] - 2026-12-03

### Added

- S3 connections accept `allowedBuckets: ["*"]` to allow every bucket the credential can
  reach. Matching stays exact otherwise (`orbit-*` is not a pattern); an empty list still
  denies every operation, and `buckets.list` shows only permitted buckets.

### Fixed

- Rename the EWS read-state capability to the valid lowercase id `mail.mark_read`; the
  client still accepts the old `mail.markRead` spelling for stored definitions.
- The worker tool broker now serves Exchange connector tools; `exchange` was missing from
  the connector filter, so agents saw zero mail tools and fell back to shell commands.
- Worker request bodies replace NUL characters before posting, so tool results or mail
  text containing `\u0000` no longer make execution-event and audit writes fail with 422.

## [0.33.12] - 2026-12-03

### Fixed

- EWS SOAP envelopes declare the `t` and `m` namespaces on the Envelope, so the `FindItem`
  and other Body elements are valid XML for Exchange instead of returning HTTP 400.

## [0.33.11] - 2026-12-03

### Fixed

- EWS folder requests no longer add a `<Mailbox>` element for delegate access; the target
  mailbox is routed with `X-AnchorMailbox`, matching working Exchange clients. Requests now
  also send the correct `SOAPAction` header.

## [0.33.10] - 2026-12-03

### Fixed

- Release image scanning blocks on fixable CRITICAL findings and reports HIGH findings
  without blocking, so upstream npm/kubectl advisories do not hold every patch release.

## [0.33.9] - 2026-12-02

### Added

- Exchange EWS `accessType` (`delegate`, `impersonation`, `own`) so delegate routing and
  the ExchangeImpersonation header can be selected explicitly; 400 responses now include
  the SOAP error text.

## [0.33.8] - 2026-12-02

### Fixed

- EWS requests send the target mailbox as `X-AnchorMailbox`, fixing delegate-access routing
  when the credentials belong to a delegate account rather than the mailbox owner.

## [0.33.7] - 2026-12-02

### Added

- Exchange EWS connections support `authMode: ntlm` in addition to Basic auth, using the
  same domain/username/password credential and HTTP/1.1 through the bundled curl client.

## [0.33.6] - 2026-12-02

### Fixed

- Upgrade Alpine runtime packages in the web image. Document the npm node-tar and Pi
  cross-spawn/minimatch findings in `.trivyignore` until upstream releases update them.

## [0.33.5] - 2026-12-02

### Fixed

- Document the npm-bundled node-tar findings in `.trivyignore` until npm ships the patched
  tar; the Pi worker keeps npm for agent package management.

## [0.33.4] - 2026-12-02

### Fixed

- Update ed25519-dalek/curve25519-dalek to the patched release, disable unused NATS nkeys
  features, and refresh the lockfile for RUSTSEC-2026-0620.
- Execution detail asks for at most 500 events (the API's documented page limit) instead of
  1000, which returned 400 and left the live stream without a resume cursor. Finished runs
  no longer open a live stream at all.

## [0.33.3] - 2026-11-27

### Fixed

- Image scans now upgrade Debian packages at build time and use current Docker/kubectl
  binaries. The remaining Next.js- and kubectl-bundled dependency findings with no upstream
  fix are documented in `.trivyignore` until patched releases are available.

## [0.33.2] - 2026-11-27

### Fixed

- Refresh the workspace lockfile for the release so `cargo check --locked` passes on the
  declared MSRV.

## [0.33.1] - 2026-11-27

### Fixed

- Release image scanning uses valid pinned Trivy and artifact-upload action revisions, so
  the release gate can actually run.

## [0.33.0] - 2026-11-27

### Added

- Start work can create a new agent or agent team inline. The Work draft survives the Studio
  detour, and the new resource is selected on return; nothing starts automatically.
- Agents list: bulk **Activate** for restored/draft agents, with a dry-run preview and the
  same license and audit rules as single activation, plus **Select all** for the current
  filtered result.
- Container image vulnerability scanning: Trivy scans the six published images for
  fixable CRITICAL/HIGH findings before the chart or GitHub release is created, and emits
  a CycloneDX SBOM per image.

### Changed

- Consistent resource-list controls: Select all on every selectable list, team/visibility
  filters on worker profiles, and an Applies-to/access column on outputs. Worker profiles
  can be selected for bulk access changes.
- Worker profiles no longer carry a provider/model selection. Provider and model are chosen
  on the agent or team; migration 0070 clears stale profile values so they cannot drift
  from the provider catalog or block provider deletion.

### Fixed

- Renaming a model provider now updates current agent specs and definition YAML, and Agent
  Team model and step overrides in the same transaction. Historical agent versions stay
  unchanged.

## [0.32.0] - 2026-11-27

### Added

- Optional read-only control-plane MCP server (`orbit-mcp`) for external MCP clients:
  list/read agents, teams, executions, events and team runs with the caller's ORBIT token.
- Exchange EWS mailbox-consumption capabilities: `mail.search` can filter unread mail and
  received-after, and `mail.markRead`/`mail.move` let a 24/7 agent consume messages and
  avoid processing the same mail repeatedly.
- Exchange EWS `mail.send`, `mail.reply` and `mail.forward` capabilities. Replies use the
  original sender/subject; forwards carry attachments. Recipient allowlists support exact
  addresses, `*@domain` and explicit `*`; sending remains an external side effect and
  requires a send binding.

## [0.31.0] - 2026-11-26

### Added

- Exchange on-premises connector (EWS): read-only mail search, message reading and
  attachment download through the tool broker, with HTTPS/Basic auth, mailbox/folder
  allowlists and attachment size limits.
- Email (SMTP) outputs: send the rendered run text through an authenticated SMTP server
  with STARTTLS, SMTPS or a trusted plaintext relay. The non-secret destination and
  message settings live in the output config; the username/password stay write-only.

### Changed

- All growing list endpoints return the shared `{items,nextCursor,total}` envelope with
  validated `limit`/`cursor` paging; PATCH is partial everywhere, invalid state changes
  return 409, and oversized requests, bad query values and rejected framework errors use
  the normal error envelope (#443).
- Skills, environments and worker profiles now show their owning team and access scope too.
  Skills and environments can be filtered by team and visibility; worker profile cards show
  the access label next to their scope badges.
- Resource lists for agents, agent teams, connections and model providers show the owning
  team and access scope, with team/visibility filters. The shared list component keeps the
  information visible in the mobile row layout.

### Fixed

- OpenAPI now matches the wire format: team step `activatedBy` is an array, connector bindings use `connectionId`, output tests return 204, an existing agent runtime can return 200, `/import` documents its body, and execution creation documents `Idempotency-Key`.
- Every documented operation declares the shared `ErrorResponse` component for 400/401/403/404/409/422/429, and contract tests check team-run and connector-binding payloads against the generated types.

## [0.30.2] - 2026-11-26

### Fixed

- Running an agent whose spec still points at a removed connection now names that missing
  connection in the error, instead of the bare message "connection"; choose another
  connection on the agent.

## [0.30.1] - 2026-11-26

### Changed

- CI checks more before a release (#213):
  - the workspace is type-checked on the declared minimum Rust version (1.94), and images,
    the chart and the release wait for that job;
  - every rendered Helm variant is validated with `kubeconform -strict` against
    Kubernetes 1.30, and the default values without the launcher admission policies
    against 1.27;
  - every job that does not publish declares `contents: read`;
  - `info.version` in `packages/api-client/openapi.json` must equal the release version:
    `scripts/check-versions.sh` compares it and `scripts/bump-version.sh` updates it. See
    [testing.md](docs/development/testing.md#what-ci-enforces).

### Fixed

- The default executions list total and the retention job's archive step no longer scan the
  whole `executions` table: migration `0067` adds two partial indexes that hold only
  unarchived rows, so both follow the retention window instead of all history. On a seeded
  database with 1M executions the list total went from a parallel sequential scan (57 ms,
  53k buffers) to an index-only scan (14 ms, 5k buffers), and the archive step from 140 ms
  to under 2 ms. `scripts/perf/` holds the seed and EXPLAIN scripts used for the check
  ([#209](https://github.com/opsifyhq/orbit/issues/209)).
- Cancelling a team run or its queue item, or deleting the team, no longer leaves a step
  that was starting at that moment running: the cancel asks the run's executions to stop
  again after marking the run, and a step start that finds its run ended stops its own
  execution (#393).
- Cancelling a team run or a running queue item now applies the cancelled outcome to the
  source issue (claim label removed, `failedLabel` added), so the issue no longer stays
  claimed. See [Closing the loop](docs/architecture/agent-teams.md#closing-the-loop) (#393).
- A team run whose worker was lost, restarted or terminated by the runtime is no longer
  retried when the team-run loop or the outcome reconciler sees the failed step before the
  platform closes the run: the "without retry" decision is now read from the stored
  execution error, also across API restarts, and nothing runs after that step in a workflow.
  Refreshing a terminated worker launch no longer reports a failure (event, audit entry,
  failed team step) for an execution that another path had already ended, including one that
  succeeded (#394).
- A run that a worker claimed but never started is ended as `worker_did_not_start` after
  600 seconds again (or forced 60 seconds after a cancel request), even while the worker
  keeps listing it in its heartbeats; renewing its lease no longer counts as activity.
  During a rolling update, late heartbeats from the old pod's boot no longer fail the new
  pod's executions as `worker_lost`: only a newer boot counts as a restart
  (#395).
- An agent's `maxConcurrentExecutions` and `maxExecutionsPerHour` hold under parallel
  requests: the count and the insert now happen under a per-agent lock, for manual runs,
  reruns, schedules, team steps and 24/7 runtime ticks. Ten parallel requests against a
  limit of one could start several runs (#433). A rerun over the concurrency limit now
  answers `429`, like a manual run, instead of `409`.
- A retried worker event post no longer stores the event twice: the worker sends one
  `eventId` for every attempt and the API returns the stored event for a repeat (#433).
  See [the runtime contract](docs/architecture/runtime-contract.md).
- Deleting a provider, connection or agent that is still in use is refused with `409`
  naming what uses it (in `details`, path `usedBy`), instead of leaving agents, agent
  teams, environment mappings and worker profiles pointing at nothing (#434). The agent
  delete dialog lists what is removed with the agent (executions, triggers, tool
  policies, memory, outputs), the audit entry records it, and
  `GET /api/v1/agents/{id}/delete-impact` returns both lists.
- An OpenCode run whose assistant text passed 200,000 bytes no longer loses its final
  answer: the adapter now drops the oldest text instead of the newest, so `output.text`
  (and a workflow step's `OUTCOME:` line) is always the end of the run (#435).
- A run whose input payload (a previous workflow step's answer, memory, connector context)
  does not fit the 100 KiB prompt limit now starts: the OpenCode and Pi adapters shorten
  the payload's largest strings in the middle with a visible marker, instead of failing
  the run with `invalid_config` (#435). See
  [the runtime contract](docs/architecture/runtime-contract.md#inputs).
- Long runs stay responsive in the web app (#455). The execution timeline renders only
  new rows when live events arrive (it rendered every row on each 50 ms flush, 5,000 in
  "Everything" on a long run), formats event details only when they are opened, and lets
  the browser skip rows outside the scroll box. While a team run is active, the team-runs
  list polls only its newest page instead of every page loaded with "Load older runs".

### Security

- A workspace tool named like one of ORBIT's own MCP tools no longer skips the native tool
  policy. `/policy` lets a broker tool through only when the harness hook reports that it
  comes from the ORBIT MCP server (Pi reads this from its tool registry; OpenCode refuses
  to start when the workspace defines `orbit`-prefixed custom tools); bare names and other
  origins are classified as native tools. Pi's `codemode` stays a `read` because each tool
  its scripts call goes through the same hook; this is now documented in the
  [runtime contract](docs/architecture/runtime-contract.md) (#401).

## [0.30.0] - 2026-11-25

### Added

- **Stop run** on a running team run's page: it asks first, then cancels the run and its
  live step executions. Ended worker launches can be archived or deleted from
  **Workers → Launches**, which gains an "Archived" view (#440).

### Changed

- Kubernetes `pods.delete` without `gracePeriodSeconds` now uses the pod's own grace period,
  as `kubectl delete pod` does, instead of force-deleting; pass `0` to force (#391).
- Helm: with `networkPolicy.enabled=true` the chart refuses to serve `/metrics` without a token on the API port, which worker pods can reach. Set `monitoring.port` (as `values-prod.example.yaml` now does) or `monitoring.token`, or set `monitoring.allowWorkersOnApiPort=true` to accept the exposure ([#398](https://github.com/opsifyhq/orbit/issues/398)).
- The API reads the outbound network policy (`ORBIT_OUTBOUND_*`) once at startup and keeps
  it in its state, and the integration tests inject a policy and a licence instead of
  changing process environment variables, so a test that allows loopback can no longer
  loosen the outbound guard for other tests (#445).

### Fixed

- Worker launches no longer hold the installation-wide licence lock across the launcher
  call, and take no lock when the licence sets no worker limit, so one slow launcher no
  longer serialises every launch or makes other replicas answer `409 license limit is busy`
  (#396). The in-process wait for the lock now counts toward the same 10-second deadline.
  Under a limit, re-activating an agent reads its status under the lock, a duplicate
  request with the same idempotency key at the exact execution limit gets the first
  request's execution instead of `402`, and a first OIDC login that links a pre-provisioned
  user no longer needs a free seat. See [Licensing](docs/guide/licensing.md).
- Web forms no longer report a refused access (sharing) change as a full save (#397).
  Edit pages stay on the form with the access edit intact and say that the resource
  was saved but access was not; create pages open the new resource's edit page to set
  access again.
- A Kubernetes connection's `allowedResources` follows capability changes made in the
  web form: adding `pods.logs` adds `pods/log`, and removing capabilities shrinks the
  list. A deliberate override in Advanced config is kept, and the form shows the list
  that will be saved (#397). See [the Kubernetes connector guide](docs/guide/kubernetes-connector.md).
- Metrics: the HTTP request families no longer reach their series cap in normal use (it is now sized for every route template, method and status class), and the in-flight execution count uses a new partial index instead of reading every execution, so scrapes stay cheap as history grows ([#398](https://github.com/opsifyhq/orbit/issues/398)).
- A launched worker whose container never ran (image pull or container config errors such as
  `ImagePullBackOff`, `ErrImagePull` or `CreateContainerConfigError` with no earlier
  termination) now ends as `worker_did_not_start`: only runs still `dispatched` to it fail,
  marked retryable, and team queue items keep their retry. Previously these ended as
  `worker_exited` with no retry although nothing ran. A Deployment whose evicted pod is still
  listed next to a live replacement now follows the replacement instead of failing the
  launch, and the OOM fallback for older launchers no longer matches words such as "room"
  (#399).
- Web editors keep their state straight (#400). Switching a Kubernetes connection between
  service account and kubeconfig clears what was entered for the other mode, and an edit that
  changes the mode asks for a new credential instead of keeping the old one under the wrong
  mode. The connection and worker-profile editors warn before leaving with any unsaved field,
  not only an unsaved access change, and the worker editor does so when creating a profile
  too. Changing a resource's access refreshes its lists (teams, worker profiles and
  environment mappings were not refreshed), and providers for different harnesses that share
  a provider name resolve to the one for the worker's harness.
- A short database outage no longer turns into permanent failures (#436). A storage error
  while a worker claims an execution puts the execution back in the queue instead of
  failing it as `invalid_config`; a 24/7 runtime is only stopped when its agent is really
  gone, and other lookup errors are retried on the next tick; `GET /api/v1/worker/env`
  answers with an error instead of a shorter list, so a run whose environment mapping
  points at a removed connection or secret fails with the variable name instead of
  starting without it. See [Worker profiles](docs/guide/worker-profiles.md).
- Every resource now uses the same 120-character name limit (#438). Providers,
  connections, outputs, env mappings, agent teams, access teams, API tokens, worker
  profiles and worker tokens used to accept names of any length; a portable import is
  checked the same way, and renaming a provider to an empty name is refused instead of
  stored. An encoded NUL (`%00`) in a path or query string returns 422 instead of a 500
  storage error.
- A form with unsaved changes now also asks "Leave without saving?" on browser Back and
  Forward and when a command-palette entry leaves the page; before, only links and closing
  the tab asked and the draft was lost (#439).
- The audit log in Settings pages back past the newest 25 entries (**Load older
  activity**), can be limited to one kind of activity, and names the changed item in each
  row, with the target id, request id and metadata under **Details**. The Approvals page
  loads **Recent decisions** apart from the queue, so more than 100 waiting requests no
  longer leave it empty (#441). `GET /api/v1/audit-logs` accepts `area` and
  `GET /api/v1/approvals` accepts `status=decided`. See
  [Settings](docs/guide/settings.md#audit-log).
- The workflow editor no longer adds an Undo step for "Add an input" or "Add an output"
  when there is nothing to add: the button is disabled and says why. Steps whose agent is
  archived read "Archived agent: <name>", and a list that is still loading or failed to
  load no longer calls every agent unavailable. The editor now also checks the server's
  120-line limit, outcomes on lines that do not follow one, instruction length and step
  and line ids, and both sides are tested against one shared fixture (#442).
- The team background loops (every 2 seconds on every API replica) no longer scan all team
  run and queue history: migration `0065_team_loop_indexes` adds partial indexes that hold
  only running rows. The worker cancel poll (every second per running execution) is one
  query instead of four for executions bound to the polling token at claim
  ([#447](https://github.com/opsifyhq/orbit/issues/447)).

### Security

- Changing whom ORBIT trusts for sign-in through `PUT /api/v1/settings/oidc` (issuer,
  JWKS URL, audience, client id, redirect URI, identity and role claims, provisioning,
  role sync, verified-email and mapped-group rules, team mappings) now needs every
  permission (an Owner). A delegated `settings:write` role could previously point sign-in
  at an identity provider it controls (#387). See
  [the OIDC guide](docs/development/oidc.md#configure-from-the-ui).
- Kubernetes connector: object names and namespaces must be Kubernetes names, so `.`, `..`
  and empty values can no longer turn `pods.get` into an unredacted list or `pods.delete`
  into a collection delete. `pods.delete` returns `{deleted, namespace, name}` instead of
  the deleted Pod with its environment values, and pod and deployment results are redacted
  whatever their shape. The connection test no longer echoes a non-Kubernetes response
  body, and `defaultNamespace` and `namespaces` are validated when a connection is saved
  (#391).
- Approval requests no longer hide the end of a long tool call. The worker now sends arguments up to 64 KiB whole (they were cut at 4000 bytes), and longer ones keep both the start and the end with the number of bytes left out. The approval view shows an "Arguments truncated" warning with the full size, and long summary values say they are cut. Shortened arguments in execution events now end with `[truncated: N bytes in total]`. See [Approvals](docs/guide/approvals.md) ([#392](https://github.com/opsifyhq/orbit/issues/392)).

## [0.29.1] - 2026-11-25

### Changed

- `croner` 11 for schedule parsing and previews in the web app.
- `hmac` 0.13 and `sha2` 0.11, with the S3 SigV4 signer updated to the new
  `KeyInit` import. The versions move together because both use `digest` 0.11.
- Tailwind CSS 4 for the web app, using `@tailwindcss/postcss` and the existing design
  tokens through `@config`. Borders keep ORBIT's token as their default colour.
- `@types/node` 26 for the web workspace.
- `@xyflow/react` 13; the workflow canvas uses `forceColorMode` for its explicit
  light/dark theme instead of the removed `colorMode` prop.

## [0.29.0] - 2026-11-25

### Added

- Audit entries for team create, update and delete, team run start (with
  `autoApprove`) and queue enqueue, run, retry, requeue and cancel (#432).

### Changed

- Workflow teams: step cards show their outputs (one per outcome, plus done, failed and
  always) and lines take the colour of the output they leave. The editor arranges the
  steps after every change and has undo, a full-screen mode, multi-select dragging and
  inputs and outputs for every step. See [the guide](docs/guide/agent-teams.md#workflows).
- `PATCH /api/v1/agent-teams/{id}` is a partial update: fields left out keep their value
  and `null` clears an optional field (before, a client that left out `autonomy`,
  `connectionIds` or `workSource` cleared them). `expectedUpdatedAt` refuses a write over
  someone else's change with 409; the team editor sends it (#432).
- Manual queue enqueue stores a batch all or nothing (at most 500 items). An item whose
  `externalKey` is already queued is returned unchanged with `created: false`, and the
  response is 200 when nothing was new. `GET .../queue` takes `limit` and `before` to page
  back through older items (#432).
- Database-backed tests fail in CI (`CI=true`) when `ORBIT_TEST_DATABASE_URL` is missing,
  instead of skipping and leaving the job green (#445).
- An unknown path shows an ORBIT "This page does not exist" page: it names the path,
  opens search, and links to Overview, Executions, Agents and Agent teams. A detail page
  whose link has a malformed id says "not found" instead of a parser error and a Retry
  that cannot help (#456).
- Lists (agents, teams, skills, connectors, model providers, outputs, environments, team
  runs) and execution rows lay out by their own width, not the window's, so names stay
  readable with the sidebar open at tablet widths (#456).
- Team-run groups in Executions show the team name, the task and the run status instead
  of "Agent team run" and an id (#456).
- Create and edit pages have their own browser title ("New agent", "Edit skill") (#456).

### Removed

- `GET /api/v1/agent-instances`: it always returned an empty list, since nothing creates
  agent instances (#452).

### Fixed

- The next workflow step and the run's result get a step's answer without its
  `OUTCOME:` line.
- Workflow canvas accessibility: connection handles have a 32px hit area (the dot stays
  12px); Enter or Space on a focused step opens it in the editor, Escape clears the
  selection and an arrow-key nudge is saved like a drag; selecting announces one short
  line instead of the whole form; replacing a workflow with an example asks in ORBIT's own
  dialog; scrolling and the canvas viewport do not animate with reduced motion on (#448).
- A team run no longer ends with steps still "running": every path that ends a run
  (queue cancel, a failed start, a failed run) closes its running steps. A run whose
  worker launch fails is ended before the error is returned, and a launch that fails for
  a later step fails the run instead of leaving a queued execution nothing will claim
  (#431).
- `POST /api/v1/api-tokens` refuses an `expiresInDays` below 1 or above 3650 with 422.
  Before, 0 or a negative value created a token that never expires, and larger values were
  silently cut to ten years (#438).
- A request body with a NUL character (`\u0000`) gets a 422 instead of a 500 storage
  error; a worker token for an unknown harness kind and a trigger on an archived agent are
  refused (#438).
- Agent-team validation names only the fields that are wrong (a team with a name but no
  steps no longer gets "name is required"), and points at the step that is wrong:
  `steps[1].agentId`, or `workflow.nodes[2].agentId` for a workflow (#438).
- A caller-supplied `X-Request-Id` is only reused when it is 1 to 128 letters, digits,
  `.`, `_` or `-`; other values (quotes, `<`, spaces) are replaced by a generated id
  instead of being echoed in the response header and error body (#443).
- API log lines carry the right request id: the request span was entered across an
  `await`, so on a busy server a line could show another request's id. Refused (4xx) and
  failed (5xx) requests now leave one `request finished` line with status, route and
  latency at the default level (#444).
- A worker token's last-used time is written at most once a minute instead of on every
  worker request, which made that row the busiest write in the database while executions
  ran (#447).
- A stored harness without an adapter in this build is reported as planned; a second,
  outdated status table that called OpenCode "scaffolded" and Pi "planned" is removed. The
  Work page no longer shows two options that could never be switched on (#452).
- A worker started without `ORBIT_WORKER_HARNESSES` claims only harnesses with an available
  adapter (`mock,opencode,pi`), not planned ones it can only fail (#452).
- `make compose-up`, `compose-down`, `compose-logs` and `compose-reset` pass
  `--env-file .env` and stop with a hint when it is missing.
- The weekly dependency-watch issue body no longer runs the commands it mentions.
- Docs: the execution lease is a fixed 90 seconds (`ORBIT_EXECUTION_LEASE_SECONDS` was
  never read), the API has no OpenTelemetry export, and the tool broker has been the
  `orbit-worker mcp-broker` subcommand since #315; the empty `services/mcp-broker`
  directory is removed (#453).

### Security

- A cloned repository can no longer add code to the harness process: after checkout the
  worker removes OpenCode plugins, tools, agents and dependency files, Pi extensions and
  settings, and code-loading keys of a repository `opencode.json`, before ORBIT writes its
  own files. The removals are reported as an execution event and never committed (#428).
- Native-team runs no longer store subagent system prompts in the execution and team-step
  input, where anyone who can view the team or the primary agent could read a private
  agent's prompt. The worker receives the prompt when it claims the step; migration 0064
  removes the stored copies (#429).
- X context hydration follows tool policy: a deny or require-approval rule for
  `posts.search` skips it, and each search is recorded as a tool call. Without a `query`
  in the run payload or the connection config, hydration is skipped instead of sending
  the task text to X (#430).
- The unauthenticated `GET /api/v1/meta` returns only the licence tier, whether it is
  valid and the available features. Customer, licence id, limits and dates stay in the
  authenticated `GET /api/v1/license` (#449).
- A licence's `orgSlug` claim (as written in ADR 0010) is read; it is recorded, not
  enforced. `resource_permissions`, which the sharing endpoints require, is listed as an
  available feature instead of triggering the "not available in this release" warning
  (#449).
- Worker credential and environment value types print `[redacted]` instead of the value
  when formatted with `Debug`, so a future debug log cannot leak a secret (#451).

## [0.28.7] - 2026-11-24

### Fixed

- OIDC JWT validation works with jsonwebtoken 12: enable its `rust_crypto` provider.
  Without it, valid IdP tokens failed at runtime even though the build and non-signature
  tests passed. A real RS256 token/JWKS regression test now covers this.

## [0.28.6] - 2026-11-24

### Fixed

- Work-source auto-run starts as the team owner, queue items cannot retarget team
  credentials outside the configured repositories, and team autonomy elevation is
  checked at save and at every step start (#383, #384, #385).
- S3 outputs write to their own configured bucket and permanent S3 errors fail once
  instead of retrying five times (#386).

### Changed

- Dependency updates: Node 26 images, aes-gcm 0.11, async-nats 0.53, base64 0.23,
  jsonwebtoken 12, tower-http 0.7 and the GitHub Actions group. Dependabot now groups
  npm updates within minor/patch; breaking majors are kept for dedicated migrations.

## [0.28.5] - 2026-11-24

### Added

- Agent, team, connection, provider, skill and environment create forms can set
  visibility and owning team before the first save; the access patch is applied with the
  new resource id.

- The Executions list groups repeated scheduled runs per trigger/agent into a collapsed
  header, while keeping team-run steps grouped as before.

- Dependabot coverage for Cargo, npm, Docker and GitHub Actions, plus a scheduled
  dependency watcher and `versions.json` source of truth for Rust, Node, PostgreSQL,
  Helm and the harness/CLI pins.

- Harness inputs over 96 KiB are rejected by the API before a run is created; Pi session
  storage now lives outside the per-execution workspace so continuous runs can resume.
  Pi also clears a provider error when a later assistant message succeeds.

- Agent Team **workflows** (#9): a third team mode next to pipeline and native. Steps are
  joined by lines that follow success, failure or an outcome the agent reports
  (`OUTCOME: pass`), so a team can branch, run steps in parallel, join them again and
  loop with a limit per step. Team Studio has a canvas editor with a list view for
  phones and three examples; the run page draws the graph with the state of every step.
  Workflow teams work with the queue, work sources, exports and imports. Existing teams
  are unchanged. The mock harness reports outcomes too (`[outcome:a,b]` in the task
  steers it), so a workflow can be tried without a model. See [the guide](docs/guide/agent-teams.md#workflows) and
  [decision 0015](docs/decisions/0015-team-workflows.md).

### Fixed

- Agent Team autonomy (#385): a fixed team policy that asks less than an agent's own
  approval mode (for example level 4 `auto` over level 4 `always`) now counts as an
  elevation, needs manage access to that agent and is audited. Each step is checked
  against the agent's current policy when it starts: if the agent became stricter after
  the team was saved, the step runs with the stricter policy and logs a warning. Teams
  with a fixed policy above an agent's own policy that were saved before this release run
  with the agent's policy until someone who can manage the agent saves them again. The
  team form now defaults a fixed policy to level 3 with each agent's own approval mode.
- Agent Team queue items can no longer retarget the team's credentials (#384): enqueue and
  start refuse repositories outside the team's configuration, and the work-source outcome
  writer and dispatcher stay inside the source's repository and the connection's
  `allowedRepositories` / `allowedProjects`.
- S3 outputs created in the web UI can deliver (#386). An output's configured bucket is
  its allowlist, so it no longer needs `allowedBuckets`; a config that cannot write to its
  own bucket is refused when it is saved, and permanent S3 errors (403, 404, blocked
  endpoint, invalid key) fail the delivery instead of retrying it five times.
- Cancelling a team run now closes its steps: a cancelled run no longer shows a step as
  still running, and its page says the run was stopped instead of "The run failed".
- A failed OpenCode run names the reason OpenCode reported (for example a provider that
  refused the request) instead of only "opencode exited with 1".
- The Run dialog of a team no longer fills in the team's goal as the task. A blank task
  still runs the goal, which is now sent once instead of as both task and context.
- Work-source auto-run starts team runs again (#383). It acts as the team owner instead of
  a nil system user that the database refused; a refused preflight marks the queue item
  failed with the reason, and a team without an owner shows why in its poll status. Later
  auto-launched steps fall back to the team owner when the requester was deleted.

## [0.28.4] - 2026-11-23

### Added

- S3 object storage as an execution output and a tool-broker connector for Amazon S3 and
  RustFS: rendered runs upload to a bucket/prefix, and agents can list/get/put/delete/copy
  objects under bucket, prefix and size allowlists.
- Agent Teams can declare a fixed autonomy level for every step and native subagent, or
  follow each agent's own level. Raising a step agent above its own level requires manage
  access to that agent and is audited as `team.autonomy_elevated`; the policy is
  snapshotted into the run.
- Agent and Agent Team pages show their linked outputs and can create a new output with
  that scope preselected; Work's Then section links to the same scoped creation form.

### Changed

- User YAML is parsed with the maintained `serde_norway` fork under the existing
  `serde_yaml` dependency name. Imports reject anchors/aliases and documents over 1 MiB,
  and cargo-audit warnings are copied to the CI job summary.
- Kubernetes connections use an authentication dropdown, kubeconfig file upload, a
  comma-separated namespace field, and derive `allowedResources` from the selected
  capabilities (Advanced config can override it). The connection test falls back to a
  configured namespace when cluster-wide namespace listing is not permitted.
- Kubernetes connections can restart a deployment or delete a stuck pod through the
  broker. Both are external side effects, so autonomy and approvals apply.
- `namespaces: ["*"]` lets a Kubernetes connection follow the kubeconfig/RBAC namespace
  access instead of an explicit allowlist.
- Array and object connection config fields can be typed normally; they commit on blur
  instead of parsing every keystroke.
- The team run dialog shows a fixed team autonomy and no longer labels auto-approve as a
  Level 4 override.

### Fixed

- Running executions now have a per-execution lease/heartbeat and worker boot identity.
  A restarted worker fails executions from the previous boot, a live worker that stops
  reporting a run produces `harness_unresponsive`, and API startup reconciles once (#342).
- Kubernetes and Docker worker terminations are surfaced with a structured reason
  (`worker_oom`, `worker_evicted`, `worker_exited`, `worker_lost`) plus pod/container name,
  restart count, exit code and termination time. Every in-flight execution on the terminated
  worker fails with that reason, its team step/run/queue item ends without an automatic
  rerun, and the cause is audited. A background pass polls live launches every 15 seconds so
  this no longer depends on someone opening the Workers page (#343).

## [0.28.3] - 2026-11-23

### Changed

- Removed dead Rust APIs, unused dependencies and the `ORBIT_SCHEDULER_ENABLED` toggle;
  the standalone `services/mcp-broker` crate is now the `orbit-worker mcp-broker`
  subcommand (#315).

### Fixed

- Pending approvals expire with the execution, Telegram retries resume after the last
  accepted part, schedule triggers shut down cleanly and terminal output deliveries are
  pruned with bounded batches (#311, migration `0058`).

## [0.28.2] - 2026-11-23

### Fixed

- The worker tool broker serves every connector binding (GitHub, GitLab, Kubernetes, X)
  instead of only the first, so a GitLab capability is no longer a 403 when another
  connector comes first (#307).
- Native Agent Team subagents get explicit OpenCode permissions at L4, so they receive
  shell/edit/write tools instead of stopping at the interactive default.
- GitLab 403 responses now name the missing `api` scope or project role.

## [0.28.1] - 2026-11-23

### Fixed

- OpenCode L4 agents now get explicit `allow` for `bash`, `edit`, `write`, `patch`,
  `multiedit` and `apply_patch` instead of relying on OpenCode's non-interactive default
  (ask), which aborted before the ORBIT policy hook could approve. Repository
  `opencode.json` can no longer disable write tools that the platform authorised at L4.

## [0.28.0] - 2026-11-23

### Added

- Prometheus metrics, a dedicated metrics listener/token, ServiceMonitor support and
  observability docs (#297).
- The running ORBIT version is shown in the web shell and signed-out screens.
- A redrawn architecture diagram reflecting the current worker/control-plane flow.

### Changed

- Connector tools stay within their connection allowlists: GitHub refs/state, GitLab
  groups/projects and Kubernetes pod/deployment redaction (#323). Empty Kubernetes
  allowlists now deny instead of allow.
- Multiple connector bindings contribute their tools independently; repository path rules
  are shared and pod log tails are bounded/UTF-8 safe (#307).
- Run paths share use checks for work sources, idempotent replay, skills and team env
  mappings (#322).
- Worker tokens are kept on bootstrap, launch deletes are guarded and OOM events are
  recorded (#306).
- Kubernetes/Docker isolation is hardened: confined launcher, NetworkPolicies, sandboxed
  Docker containers and production guardrails (#212).

### Fixed

- Single-execution workers stay alive for the reaper (#298).
- Cancelling a team run stops its step executions (#299).
- Worker Git uses the connection's custom CA bundle and pushes to the configured
  repository, not the workspace remote (#300, #301).
- Kubeconfig/API URLs are guarded against edited credentials and SSRF (#321).
- Native tools require approval in every run path, with a fail-closed plugin and validated
  harness config (#303).
- Team model overrides apply at run time, including temporary-limit and idle-lease
  handling (#305).
- Settings role mappings, access toggles and access teams enforce a grant ceiling (#324).
- Release/image gating, harness-image checks and NATS PR coverage (#312).
- Small hardening: worker bootstrap, export/license/settings edges and MCP env (#325).
- Git clone/push no longer fails with `cannot exec .orbit-git-askpass-*.sh: text file busy`.
  The helper is closed before exec; Linux returned ETXTBSY while the write handle was open.
- Anonymous routes are rate limited per client IP behind trusted proxies (#302).

## [0.27.0] - 2026-11-21

### Added

- Read-only access overview for a team at `/teams/{id}` and `GET /api/v1/teams/{team_id}/resources`: owner, visibility, effective access and last update, with server-side filtering so a caller never sees resources they cannot read (#231).
- `pnpm docs:check` (`scripts/check-docs.mjs`) validates documentation links, anchors, `docs/navigation.yaml` coverage and repository paths (#16).

### Changed

- Model providers follow the Agents pattern: a registry list (search, type filter with
  counts, status, default model and catalog size, bulk **Change access**, count), a page per
  provider (`/models/<id>`) with Test, Edit, Disable, export and delete, and Provider Studio
  (`/models/new`, `/models/<id>/edit`: Type with presets, Connection with **Test
  connection**, Models, Limits, Access control) instead of the dialog. Test results are
  shared between the list and the page for the session. The catalog can now be edited and
  saved for every provider kind.
- License usage is installation-wide across organizations for seats, agents, workers and
  24-hour executions, enforced with transaction-scoped advisory locks; grace shows a
  countdown, and signed-but-unshipped feature flags are no longer advertised (#27).
- Unauthenticated routes are rate limited per source IP (`ORBIT_ANON_RATE_LIMIT_PER_MINUTE`,
  default 120) with the standard `rate_limited` error envelope and `Retry-After` (#218).
- MCP stdio bridges dispatch each JSON-RPC request in its own task, so an approval wait no
  longer blocks `ping`/`tools/list`; cancellation aborts the matching request and duplicate
  ids are not executed twice (#217).
- Environments follow the Agents pattern and live at `/environments` (the old
  `/environment-mappings` redirects): a registry list (search, **All / In use / Unused /
  Needs attention** filter with counts, status, the worker profiles that use each one, bulk
  **Change access**, count), a page per environment with its variables, **Used by** and
  attach, Edit, Duplicate and Delete, and Environment Studio (`/environments/new`,
  `/environments/<id>/edit`: Details, Variables, Access control) instead of the dialog. An
  environment whose variable would be empty (connection removed or without a credential) is
  marked **Needs attention**.

### Fixed

- Editing an OpenAI-compatible or Anthropic provider after a successful **Test** failed
  with "unknown field `settings`": Test stores the discovered models in
  `config.settings.models`, which those kinds rejected. Every kind now accepts `settings`.
- Creating a provider with `enabled: false` created it enabled.
- Documentation drift from the current code: X posting, Telegram outputs, team resources,
  event subjects, the worker connector list and the new docs check now match what ships (#16).

## [0.26.0] - 2026-11-21

### Added

- Output delivery history: `GET /api/v1/outputs/{id}/deliveries` (newest first, with the
  status, HTTP status, error and attempts, and the run when the caller may see it), and
  `lastDelivery` on each output in `GET /api/v1/outputs`. The output page lists recent
  deliveries, and the Outputs list shows the last delivery and marks an output whose last
  message was refused or gave up as **Failing**. Migration `0055` indexes deliveries by
  output.
- `POST /agents/{id}/executions` accepts `placement` for that run (`auto`, `local`, `docker`,
  `kubernetes`), and Start work sends the "Where" choice it always asked for.
- `PATCH /agents/{id}` accepts `expectedVersion`: an edit that started from an older version
  is refused with 409 instead of silently overwriting someone else's save. Agent Studio sends
  it and warns as soon as another version appears.
- List filters on the server: several statuses on `GET /executions` (`failed,timed_out`),
  `teamId` and `limit` on `GET /team-runs`, `executionId` on `GET /approvals`, and
  `status=current` (everything not archived) on `GET /agents`.
- `pnpm api:generate` works without a running API. The OpenAPI document is committed as
  `packages/api-client/openapi.json`; CI fails when it, the router or the generated
  TypeScript drift apart, when a release tag does not match the version, or when a PR edits
  an existing migration.
- Skill pages (`/skills/<id>`) with formatted instructions, bundled file contents, and the
  agents, teams and worker profiles that use the skill. Agent summaries now list their
  skill slugs (`skills`) so usage needs no extra requests.
- Bulk lifecycle actions for agents and skills: agents can be archived or permanently
  deleted, skills can be deleted (archive is out of scope — see ADR 0013). A dry-run
  preview explains mixed selections before confirmation, partial failures keep their ids
  selected, and one audit event records each bulk operation (#249).
- Telegram execution outputs (#268): encrypted write-only bot token, numeric chat/topic ids,
  official Bot API delivery with guarded endpoint, long-text splitting, delivery-id footers,
  actionable error hints and the existing outbox retry/dead-letter behaviour.

### Changed

- Outputs use the same patterns as Agents and Connectors: a registry list (search, **All /
  On / Failing / Off / Cannot send** filter, status, what each output sends, count), Output
  Studio at `/outputs/new` and `/outputs/<id>/edit` (Destination, Trigger, Message with an
  example of the message), and an output page with **Send test**, **Edit**, turn on/off and
  delete. `/outputs/new?agent=<id>` or `?team=<id>` preselects what it applies to.
- Documentation brought in line with the code: the README and the local setup guide have a
  Compose quick start that works (`--env-file .env`, worker token issued after the API is
  up), the API, event, domain-model, harness and connector pages match the current
  behaviour, and the guide gained pages for Start work, Executions, Approvals, Connections
  and Settings plus an architecture page for the execution plane. New `CONTRIBUTING.md`.
  `scripts/bump-version.sh` now also updates the version in the README install example.
- Archived agents can be restored (activate), as ADR 0013 already said: Restore is offered on
  the agent page and in the Archived filter.
- Worker profile `env` is write-only: responses list variable names with `hasValue`, never
  values. On update a string sets a value, `null` keeps the stored one, an omitted name is
  removed (#203).
- `authSecretName` must be on an installer-controlled allowlist (`ORBIT_WORKER_AUTH_SECRETS`,
  chart value `launcher.authSecrets`, default `orbit-opencode-auth*,orbit-pi-auth*`), checked by
  the API and again by the launcher. **Upgrade:** a profile that names another Secret fails to
  launch until the name is added (#203).
- A failed connection test is advisory: agents keep using the connection, and testing again
  restores it. Only expired and revoked connections are refused.
- The run timeout counts from the moment the harness reports running, not from dispatch
  (migration `0050`), so a slow checkout no longer times out a healthy run (#199).
- Continuous runtimes count timed-out runs as failures: they back off and stop after five (#208).
- Rerunning a single step of an agent team run is refused (409); the execution page links to
  the team run instead (#201).
- Executions filters are groups that cover every status (In flight, Needs approval,
  Succeeded, Failed, Cancelled); the Overview tiles link to exactly the set they count.
- The JetStream stream is capped at 1 GiB by default (`ORBIT_NATS_STREAM_MAX_BYTES`), and an
  existing uncapped stream is brought in line on connect (#217).
- The X connector publishes posts and replies via `posts.create` in the tool broker using a user-context token with `tweet.write`; `posts.search` stays read-only hydration. App-only tokens produce an actionable auth error (#265).
- `/readyz` no longer returns database or event-bus error text; it is logged instead (#218).
- Skill Studio replaces the skill dialogs: the same section layout as Agent and Team Studio,
  name/slug/description as fields that are written into the SKILL.md frontmatter (other keys
  kept), a Markdown preview, and bundled files as a file list with upload (text files only)
  instead of JSON. The Skills list follows the Agents list with an In use / Unused filter.
- Agent teams and Skills lists follow the Agents list: search and a status filter with counts,
  a status column (how a team gets work; whether a skill is in use), selection with bulk
  access for teams too, and a count under the list, built on shared list components. Team
  runs moved from a tab to their own page (`/agent-teams/runs`), and list headers now line up
  with their columns.
- Connectors follow the Agents pattern: the connections list uses the shared registry list
  (search, status filter with counts, status column, bulk access, count), each connection has
  a page (`/connections/<id>`) with Test, Edit, export and remove, and Connection Studio
  (`/connections/new`, `/connections/<id>/edit`) replaces the dialog with the Agent Studio
  section layout and capabilities grouped by effect.

### Fixed

- Creating an output with `enabled: false` (or **On** unticked in the form) created it on;
  it now starts off.
- Outputs now add their note (`template`) under the run summary, as the form always said;
  it was stored but never sent. Agent run messages break the line after the task instead of
  showing a literal `\n`, and generic webhooks report team runs as `team_run.<status>`
  instead of `test`.
- Anthropic providers can be saved. The database check on the provider kind still listed
  only `openai_compatible` and `harness_managed`, so creating one failed with a 500
  (migration `0054`).
- Connections "Test" works: the route was missing, a passing test could not be recorded (it
  wrote a status the database rejects, so one failed check left a connection unusable for
  good), and connectors without a probe are now reported as untestable instead of failed (#207).
- The API reference and generated client match the router again; the client had none of the
  endpoints added since v0.22 (#207).
- Autonomy inputs fail closed: a tool-policy load failure stops the run, an unparseable rule
  denies instead of being skipped, and an unknown capability gets no grant instead of read
  access. Agents cannot be saved with a capability the connector does not have (#200).
- Private skills cannot be attached to agents, executions or teams by people who may not use
  them (#201).
- Object-level access checks behind `settings:write`: worker tokens, profiles and launches,
  outputs, agent-team steps and sharing targets. Roles cannot grant permissions their editor
  lacks, only an Owner assigns Owner, and revoking an API token needs `settings:write` (a
  holder who is not an owner or admin can revoke only their own) (#202). Lists of outputs, worker tokens and API tokens are scoped to what the caller may
  see (#218).
- OIDC discovery and JWKS are cached and refreshed at a bounded rate, so unauthenticated
  requests can no longer be turned into a stream of calls to the identity provider (#218).
- Harness processes: cancel and timeout stop the whole process group (SIGTERM, grace,
  SIGKILL), nothing outlives the run, and OpenCode and Pi share one supervisor. An OpenCode
  run that reports an error and exits 0 fails instead of "succeeding" with an empty answer.
  Workspace files are never written through a symlink the repository shipped (#117, #211).
- Workers: a single-execution worker handles SIGTERM and reports its run; Cancel works during
  checkout; git operations are bounded; a cancelled run keeps its session and usage; worker
  env is fetched per run and a failed lookup fails the run instead of running without it;
  event posts are retried in order and `complete` is sent after them (#210, #217).
- State changes are compare-and-set (agent status, team runs, worker launches); deleting an
  access team that still owns resources is refused instead of orphaning them; output webhook
  secrets are removed with their output; the team dispatcher lock cannot leak; worker memory
  honours `retentionDays`; org-level worker profiles no longer claim team-private runs they
  are then refused (#215, #216, #218).
- Team-run advancement visits every running run instead of the oldest 50; audit retention
  deletes in batches; new indexes for the reapers, active counts and unindexed foreign keys
  (migration `0051`) (#208, #209).
- Web, data loss and wrong answers: a failed background refresh no longer replaces a
  half-filled form with "not found"; sharing edits made in Agent Studio or the worker editor
  are saved even when another section is open; bulk archive and delete only touch rows that
  are on screen; the Executions list loads older pages; the live timeline reconnects after a
  stalled connection and no longer replays the whole log; approvals track each card's
  decision on its own and cannot be decided after they expire; server validation errors are
  shown in the section they belong to; the whole agent registry is offered where agents are
  picked; durations no longer read "1m 60s"; `*/45` is not described as "every 45 minutes".
- Web, accessibility: labels, hints and errors are tied to their controls; semantic colours
  meet 4.5:1 on every surface; phones no longer zoom on focus or hide the focused field
  under the bars; the command palette, section navigation and live timeline are usable with
  a screen reader; Studio sections fit a 360px screen.
- New skills no longer ship the template's `name: example-skill` and placeholder description
  to agents, and editing the description now reaches the SKILL.md agents read.
- Deleting a skill names the agents and teams that use it, and Agent Studio and Team Studio
  show a deleted skill so it can be removed (the API refused to save them while it was
  referenced).
- Agents can return to an earlier configuration: a spec identical to an older version is
  saved as the next version instead of being refused ("identical to an existing version"),
  so undoing a change or removing a just-added skill works. Saving without changes still
  creates no version. Migration `0049_agent_version_revert` drops the unique checksum rule.
- Run instructions are no longer mixed with configured agent/team instructions in harness
  prompts or execution events. Team goals travel as trusted system context, native subagent
  materialization keeps primary instructions out of subagent files, and prompt provenance
  events are tagged as run instruction, system instructions or delegation (#259).
- The OpenAPI document and generated TypeScript client now cover bulk sharing, the docs
  catch-all route, browser OIDC endpoints and worker-token operations, and use the correct
  `openai_compatible` provider value. A DB-free parity test and offline spec dump keep
  `pnpm api:generate` reproducible (#207).

## [0.25.0] - 2026-11-20

### Added

- Web edit forms preserve fields they do not render, so saving teams, providers,
  connections, skills and worker profiles no longer drops hidden configuration (#205).
- Web test suite via `node --test` for HTTP classification, proxy path validation and
  login redirects.

### Changed

- API proxy validates and re-encodes path segments, adds a nonce CSP plus frame/referrer/
  no-sniff headers, preserves `next` query strings and serves docs assets/SSE same-origin
  (#219).
- 403 is treated as no-access instead of session expiry, `/no-access` is reachable, failed
  worker starts surface an error instead of a false success, and `/meta` failures show the
  retry state (#206).
- Harness I/O is bounded: oversized OpenCode/Pi lines are skipped, prompts over 100 KiB are
  rejected, tool-event data is truncated, Pi deltas are batched and CPU usage is unset when
  not measured (#118).
- Image builds verify downloaded Docker/kubectl/gh/glab/OpenCode binaries with checksums,
  keep secrets out of `deploy.sh` output, and limit the web build context (#220).
- Helm quick-start docs acknowledge the dev-auth ingress guard where required (#214).
- Schedules no longer need cron: one schedule picker in Start work and Agent Studio offers
  minutes, hourly, daily, weekly and monthly patterns, a time zone (yours by default, daylight
  saving included), a plain-English summary and the next three runs; Custom keeps raw cron with
  clear errors. Schedule summaries now name their time zone.
- Start work uses the Studio layout of Agent and Team Studio: a section rail that doubles as the
  summary, one section at a time (Who, What, When, Where, Then) and the action always in view.

## [0.24.0] - 2026-11-20

### Added

- Provider quick-start presets for OpenRouter, DeepSeek, Google Gemini and Azure OpenAI,
  plus native Anthropic provider support (Messages protocol for OpenCode/Pi and model
  discovery) (#232).
- Bulk **Access control** for agents and skills: multi-select, filtered Select all, one
  dialog for visibility/owning team, and a server-side bulk sharing endpoint with
  per-resource failures (#238).
- Kubernetes connector Test connection, shared client and client-certificate kubeconfig
  auth, with live kind tests for namespaces, pods, events and logs (#45).
- Embedded docs now follow the app navigation and render tables correctly (#234).

### Changed

- Agent Team screens follow the rest of the app: list, team page, Team Studio, run page,
  queue and run dialog (#241).
- Skill picker has Select all / Select none; resource forms flush access edits before the
  resource save, and Sharing is labelled Access control (RBAC) (#236, #237).
- Worker profiles show team-scoped claims and explain that profile visibility is not claim
  scope (#245).

### Fixed

- OIDC logins can no longer bind an email to a user already linked to another identity
  (#192), and saving sign-in settings preserves mappings and surfaces failures (#197,
  #230).
- Team-run autoApprove is capped at the agent's own autonomy, so Observe/Recommend agents
  cannot be raised to level 4 (#194, #227).
- Harness-managed models now require use of the provider, closing a cross-team credential
  path (#193, #226).
- Approval waits are counted in Job/container deadlines, so runs waiting for a human are
  not killed (#196, #229).
- Native OpenCode `task`/`subagent` dispatch is an internal action; subagents start at
  lower autonomy while their own tool calls remain individually policy-checked (#246).
- Stale worker heartbeat rows are pruned after 24 hours, and production/example values no
  longer pin stale image tags (#198, #239).
- Environment mappings now have ownership/visibility, filtered lists and manage/use checks
  (#240).
- Restored 41 regression tests lost while integrating the earlier PR backlog (#191, #224).

### Security

- Worker-side git ignores repository hooks, filters, textconv and global/system config and
  runs with a cleared allowlisted environment (#195, #228).

## [0.23.0] - 2026-11-20

### Changed

- Execution detail pages can approve or reject a pending tool call inline, with the exact
  action details, instead of navigating to Approvals first.
- Approvals are one click: the card's Approve/Reject buttons decide immediately and show a
  per-button loading state. The redundant confirmation dialog was removed.

### Fixed

- Native harness tools (bash/edit/write/read) now follow the agent's autonomy and approval
  mode when no tool-policy rule matches. L4/Auto no longer asks for every call; L3/Auto
  still requires approval and L1/L2 still deny writes. Explicit rules can only tighten
  this decision.

### Security

- Creating a trigger now requires **use** on the target agent and use of every connection
  and provider its current spec references, closing an IDOR that let an Operator attach a
  trigger to a private agent (#135).
- Agent Team queue endpoints now enforce team visibility: listing needs view and
  enqueue/run/retry/requeue/cancel need use, so non-members get `404` and team viewers
  cannot start the team's agents (#132).
- Production refuses to start with either published development master key; the Helm
  chart rejects the dev key when `platform.environment=production` (#107).

### Added

- Kubernetes connector: the connection Test button now parses ServiceAccount/kubeconfig
  credentials, reports visible namespaces and RBAC errors, and kubeconfig
  client-certificate auth is supported. The client moved to `orbit-kubernetes` so the API
  and worker share the same parser and HTTP client (#45).

## [0.22.1] - 2026-11-20

### Fixed

- OIDC/SSO redirect loop: the app shell no longer queries `/me` on public pages
  (login/callback), which cached a 401 and cleared the fresh token after sign-in.
- Team-output delivery enqueue no longer fails with "no unique or exclusion constraint
  matching the ON CONFLICT specification": the conflict target now names the partial
  unique index predicate.
- The signed-in navigation no longer flashes before OIDC redirects to the IdP; protected
  pages wait for auth metadata and `/me` instead of rendering the shell first.

## [0.22.0] - 2026-11-20

### Added

- Launcher workload names and worker ids are unique per launch (#106).
- API token scopes are bounded by the owner's current role, including custom-role changes
  and demotions (#136).
- OpenCode enforces autonomy for native tools (#110).
- Agent Studio preserves `harnessConfig` when saving (#109).
- Dashboard summary only counts agents the caller can see (#133).
- Agent version history requires agent visibility (#134).
- Schedule triggers claim atomically, support timezones, reconcile managed triggers and
  repair stuck `next_run_at` values (#111).
- CI runs `cargo audit` directly so the result fails only on real advisories, not on a
  check-run permissions error (#127).
- Embedded in-app documentation with working links (#44).
- Portable YAML/Markdown export and import for agents, skills, triggers, connections,
  providers, worker profiles, agent teams and tool policies (#80).
- Execution preflight shared by every run path: agent use, referenced connections and
  providers, harness availability and hourly quota (#140).
- Opt-in audit retention and output delivery claims (#130, #112).
- Approvals require use access, optional four-eyes, expiry handling and org-scoped secret
  references (#144).
- Worker-profile component split and calmer editor (#79).
- Worker launches: exact live lookup, no phantom launches and guarded updates (#121).

### Changed

- Worker tokens are bound to their claimed executions; memory, launches and harness paths
  are scoped to that claim (#139).
- Tool policy fails closed and derives native tool effects server-side (#141).
- Execution and approval lists apply visibility in SQL (#122).
- Deployment defaults bind infrastructure ports to loopback; Helm gains production
  guardrails (#128).
- Harness status, paths, descriptors and image URLs are documented accurately (#129).
- Continuous runtimes continue after a failed execution and Stop cannot be overwritten by
  an in-flight tick (#150, #115).
- Team runs and queue transitions are atomic and retryable (#113).
- API lifecycle uses DB-only readiness, confirmed publishes and prompt shutdown (#125).
- Worker always finishes claimed executions and reaps timed-out runs (#116).
- Launcher reports accurate launch status and workload lifecycle (#120).
- Web keeps sessions on transient errors and stops stream retry loops (#126).
- OIDC only syncs roles when a group mapping matches (#124).
- Rejections use the error envelope; settings are validated and audited (#123).
- Auth rejects wrong dev tokens and unsafe login redirects (#143).
- Credentials stay out of edited endpoints, argv and plain Kubernetes env (#142).
- Agent commits cannot expose runtime credentials; harness subprocess environments are
  isolated (#138, #137).
- Observe/Recommend deny writes; egress is labelled as not enforced (#131).
- Removed dead store code and unused dependencies (#130).

### Fixed

- Execution event sequence allocation is serialized (#114).
- Output deliveries are claimed, have no enqueue window and stop on permanent failures
  (#112).
- CI now runs real security and deploy gates and fixes the root build (#127).

### Security

- Cleared the RustSec advisories that the `cargo audit` gate (#127) reports:
  `utoipa` 5 → 6 and `utoipa-swagger-ui` 9 → 10 (drops `zip` 3.0.0, six advisories, a
  build-time dependency), and `sqlx` 0.8 → 0.9 (drops `rsa`, RUSTSEC-2023-0071, and moves
  the lockfile-only `libsqlite3-sys` to 0.40.0, RUSTSEC-2026-0459; neither was compiled).
  Generated OpenAPI is unchanged apart from ordering.

### Changed

- Minimum supported Rust version is now 1.94 (required by `sqlx` 0.9).
- Dynamic SQL is wrapped in `sqlx::AssertSqlSafe` with the reason it is safe, as `sqlx`
  0.9 requires.

## [0.21.0] - 2026-11-19

### Added

- Native tool policy hooks for Pi and OpenCode: native tools call the broker `/policy`
  before execution; deny blocks and approvals wait.
- Import OpenCode agent `.md` and `SKILL.md` definitions with frontmatter parsing,
  warnings for unsupported fields, and import buttons on Agents/Skills.
- Native Agent Team subagents can use their own agent model; OpenCode provider configs and
  subagent files are generated per model.
- Continuous monitor runtimes: start/get/stop, atomic scheduling ticks, interval,
  heartbeat, session continuity and agent-detail status. Persistent harness processes and
  the standalone code runtime remain open in #88.

### Changed

- **Agent Studio** shows one section at a time instead of one long page. A section nav
  shows each section's current value (it replaces the separate summary), marks sections
  with errors and keeps Save in view; each section ends with Back / Next, phones get a row
  of step pills, and the URL hash opens a section directly (`#model`). A failed save opens
  the first section with a problem.
- Connectors in Agent Studio are compact rows; allowed capabilities are grouped by what
  they can do (read only, change data, act outside ORBIT) instead of a warning badge on
  each.
- Skills are chosen with a searchable, fixed-height picker (Agent Studio and Agent teams)
  with an All / Selected filter. Agent team cards show skills as tags with "+N more"
  instead of a comma-joined list.

### Fixed

- Agent messages in the execution timeline render as Markdown (tables, lists, code)
  and fold long messages behind "Show all", instead of raw text cut off at 600 characters.
- Skill descriptions imported from SKILL.md no longer show YAML formatting (`>-`, `|`) or
  wrapping quotes, and are clamped to two lines in lists.

## [0.20.0] - 2026-11-19

### Fixed

- Agent YAML download uses the same-origin API proxy instead of opening/fetching the
  internal `NEXT_PUBLIC_ORBIT_API_URL` host, which browsers cannot reach.

### Added

- OIDC `requireMappedGroup` / `ORBIT_OIDC_REQUIRE_MAPPED_GROUP`: deny users whose IdP
  groups match no role or access-team mapping and show a dedicated no-access page.

### Changed

- Web UI redesigned on a documented design system (`docs/development/design-system.md`):
  theme-aware sidebar with regrouped, foldable navigation, bundled Archivo and JetBrains Mono fonts, flat
  bordered surfaces, an orbit status glyph whose shape encodes state, and shared
  primitives (`Section`, `Field`, `Callout`, `Segmented`, `ChoiceCard`, `DescriptionList`,
  `DropdownMenu`, `useConfirm`).
- Access controls (0.19.0 license gating) use the redesigned access field: without a license
  that includes `teams` and `resource_permissions`, edit forms show a one-line note instead of
  the controls and make no sharing requests. Agent access now sits at the end of the agent form,
  and agent teams gained access settings.
- The access field always shows the owning team (optional unless visibility is Team) and,
  when strict team isolation is on, explains that only that team's members can see the
  resource and how to share it with everyone.
- Navigation labels: Dashboard is now **Overview**, Work is the standing **Start work**
  action, Providers is **Model providers**, Teams is **Access teams**. Routes are unchanged.
- Overview, Agents, Executions, execution detail, agent detail, Approvals, Start work,
  Agent Studio, Agent teams, Workers, Settings (now tabbed) and the catalogue pages were
  rebuilt on those primitives. Execution filters live in the URL.
- **Environments**: mappings can now be edited and duplicated (the API already allowed it).
  Each mapping is a card showing where every variable comes from and which worker profiles
  use it; the editor picks one source per variable, suggests a name from the connection and
  flags invalid or duplicate names.

### Added

- Command palette (`⌘K` / `Ctrl+K`) for pages, agents and common actions.
- A schedule trigger can carry its own task (`spec.triggers[].task`), used as the task of
  every run it fires. Editable in Agent Studio; **Start work → On a schedule** creates one.
- Execution timeline reads as a story: what the agent said, the tools it used, which
  connector actions were allowed, blocked or sent for approval, and what a person decided.
  Agent answers render as Markdown. A run that ends without a result shows the agent's
  last message. Verified against real OpenCode runs.
- A run paused for approval shows "Needs approval" instead of "Running"; approvals show
  the repository and how long until they expire.
- Phone navigation reaches every page through a **More** sheet.
- Light / Dark / System theme choice in the account menu.
- **Activate** from the draft notice on an agent.
- Settings shows the organization default harness, team isolation, and members and roles
  to users with `settings:write`.

- The 0.18.0 additions carried onto the new design: **Export as JSON** sits in each
  row's overflow menu, access (visibility and owning team) is an "Access" block in edit
  forms, and **Run again** uses the rerun endpoint. The separate grid/list toggle for
  agents is gone: the agent list is always the compact, aligned list.

### Fixed

- Access: with strict team isolation on (the default), lists of agents, skills, worker
  profiles, connections, providers, triggers, tool policies and agent teams showed non-admins
  other teams' organization-visible resources, which then returned 404 when opened. List
  queries now apply the same rule as the detail check.
- Licenses: the `executions_per_day` limit, spelled as documented in ADR 0010, was ignored
  because the parser only read `executionsPerDay`. Both spellings are now accepted.
- **Workers → Edit** crashed on a fresh install: the seeded platform profile stored its
  inline environment mappings as `{}` instead of a list. The seed now writes `[]` and the
  editor treats anything but a list as empty.
- Workers older than the schedule `task` field could not claim runs of an agent with a
  scheduled task (their `TriggerSpec` refuses unknown fields), leaving the run stuck in
  `dispatched`. The worker context now leaves that field out; workers never read triggers.
- A run a live worker took but never started stayed `dispatched` forever, blocked the
  agent's concurrency, and could not be cancelled. The API now ends it after 10 minutes
  without activity (`worker_did_not_start`) or 60 seconds after an unanswered cancel, and
  refuses a late `running` report for an ended run with `409` so the harness never starts.
- Execution detail kept showing the status from when the page opened: status changes
  that come without an event (picked up, cancel requested) now arrive by polling while a
  run is active. A run a worker took but never started is flagged after two minutes.
- Saving an agent in Agent Studio silently removed its harness, and the placement and
  execution-mode settings were discarded. Studio now has an optional **Harness** choice:
  "Choose per run" (each run picks one, or the organization default) or a specific harness
  with its placement and execution mode, and saving keeps it. New agents start on "Choose
  per run" instead of the mock harness.
- Saving an agent whose spec did not change said "New version created"; it now says
  "Agent saved", or names the version that was created.
- Environments: "Attach to a worker" opens that worker profile with the mapping already
  ticked; "Used by" links open the profile.
- The agent **Executions** tab listed every agent's executions: the web client sent the
  filter as `agent_id` while the API expects `agentId`.
- Agent YAML export pointed at `http://localhost:8080` when no public API URL was set; it
  now goes through the same origin with the session token.
- Newly created draft agents were hidden by the agent list's default "Active" filter.
- Execution detail rendered the approval and error notices twice.
- Running an agent with no harness and no organization default failed with a raw API
  error; the run dialog now asks for the harness up front.
- OpenAI-compatible model providers could not be created: the web client sent a
  `settings` field the API rejects for that kind.
- An agent's default task was dropped on save because the shared schema did not know
  `runDefaults`.
- "Restore" on an archived agent failed with `400` because activation was restricted to
  drafts and paused agents. Activating an archived agent now restores it to active, clears
  `archived_at`, and is available again from the agent list, detail view and archive dialog.
- Start work no longer offers options it does not act on (event and connector starts,
  auto-approve, keep running); they are disabled and say so.
- New agent teams no longer save a hardcoded repository and description nobody typed.
- Start work: choosing a harness hid every agent without a harness of its own, and draft
  agents could not be chosen. It also tried to launch a worker when one was already online.
- Start work now warns when a repository is entered for an agent that cannot check it out.
- Time spent waiting for an approval no longer counts toward the execution timeout
  (`PauseClock` in the harness contract); an approval request now stays open for 15 minutes
  regardless of the run's remaining time.
- An action a person rejected is refused if the agent asks for it again in the same run,
  instead of queueing a second identical approval.
- OpenCode results contain the answer written after the last tool call, not every remark
  the agent made along the way.
- The "dispatched" event records the agent's provider and model, shown in execution details.

## [0.19.1] - 2026-11-19

### Fixed

- Pi platform providers use a temporary `models.json` with the configured base URL and
  `PI_OFFLINE=1`; airgapped workers no longer contact `api.openai.com`.
- Added a unit test for the generated Pi platform model configuration.

## [0.19.0] - 2026-11-18

### Changed

- Access is one consistent, license-gated Card in edit forms for agents, skills,
  connections, providers, worker profiles and Agent Teams.
- Access shows disabled visibility controls for unsaved resources.
- Frontend polish for worker profiles, Agent Teams and agent lists.

## [0.18.0] - 2026-11-18

### Added

- Rerun terminal executions from execution detail (`POST /api/v1/executions/{id}/rerun`).
- Secret-free resource export (`GET /api/v1/export/{resource}/{id}`) with recursive
  redaction and Export actions.
- Worker profiles with an empty image tag follow the platform image tag and auto-relaunch
  after an upgrade (token revoke, drain, replace, audit).
- Settings now renders Runtime, Access policy and Users & roles cards.

### Changed

- Resource visibility/team access moved from Share into Edit forms.
- Worker-profile and Agent Team editors grouped into sections with sticky footers.
- Agent lists have a compact list/grid view; worker/team secondary actions moved to More
  menus.
- Regenerated the OpenAPI TypeScript client.

### Fixed

- Description-only agent edits no longer fail as duplicate versions.
- Planned/scaffolded harnesses are hidden from run dialogs and rejected by the API.
- Pi auth works for launcher-created profile workers (writable copy of the Secret).
- Stale SSO tokens are cleared; login shows SSO again and invalid sessions redirect.
- Invalid/expired tokens are handled centrally on 401.

## [0.17.0] - 2026-11-18

### Breaking

- Agents no longer store `spec.harness`. Harness is selected per execution/Agent Team
  step/trigger, with an organization default fallback. Legacy versions remain readable.
- Harness-specific options move to `harnessConfig.<kind>`; run dialogs expose the harness
  override.

### Fixed

- Pi worker auth Secret is copied from a read-only seed volume into a writable
  `/home/orbit/.pi/agent` by an init container. Pi no longer fails with
  "Credential store read failed ... read-only file system".

### Added

- Run dialogs for agents and Agent Teams expose an optional harness override, so one
  agent can run on OpenCode or Pi without changing its definition.

### Documentation

- ADR 0012: agents become harness-agnostic; harness is selected per execution/team step.

### Added

- Worker-profile `nativeToolPermissions` JSON map (OpenCode `permission`), e.g. `bash:
  deny`, `shell: allow`, `edit: ask`. Editable in the worker profile UI.

### Changed

- Team roles: `lead`/`member` can use team resources, `viewer` is read-only. Execution
  creation enforces use access for the agent and referenced connections.

### Added

- Strict team isolation (default on): non-admins only see resources owned by their teams,
  regardless of org visibility. Migration adds existing users to the Default team.
- Settings → Access policy toggle and `GET/PUT /api/v1/settings/access`.

### Added

- Settings → Users & roles UI: organization role assignment and custom-role CRUD with
  permission checkboxes (owner/admin only).

### Added

- OIDC `emailClaim` / `ORBIT_OIDC_EMAIL_CLAIM` selects the unique identity/email claim
  (default `email`); use `name` when multiple IdP accounts share an email.

### Added

- OIDC `autoCreateTeams` / `ORBIT_OIDC_AUTO_CREATE_TEAMS`: create missing access teams
  from `teamGroups` mappings (Helm: `auth.oidc.autoCreateTeams`).

## [0.16.3] - 2026-11-18

### Fixed

- The OpenCode MCP config writer no longer overwrites `opencode.json`; it merges, so
  `websearch`, `tools` and `permission` settings survive.

## [0.16.2] - 2026-11-18

### Fixed

- OpenCode Web Search is disabled through the root `websearch: false` setting, which
  removes the provider prompt/tool. `tools`/`permission` alone still allowed the model to
  trigger the interactive provider request.

## [0.16.1] - 2026-11-18

### Fixed

- OpenCode Web Search/WebFetch are now hidden from the model via `tools.* = false`, not
  only permission-denied. A denied tool was still advertised and caused repeated failing
  tool calls.

## [0.16.0] - 2026-11-18

### Added

- OIDC `teamGroups` mapping (env `ORBIT_OIDC_TEAM_GROUPS`) adds users to access teams by
  IdP group, additively, with `lead`/`member`/`viewer` roles.
- Helm: `auth.oidc.teamGroups` is exported as `ORBIT_OIDC_TEAM_GROUPS`.

## [0.15.0] - 2026-11-18

### Added

- Helm: `auth.oidc.teamGroups` is exported as `ORBIT_OIDC_TEAM_GROUPS`.
- OIDC `teamGroups` mapping (env `ORBIT_OIDC_TEAM_GROUPS`) adds users to access teams by
  IdP group, additively, with `lead`/`member`/`viewer` roles.

- `glab` and `gh` are bundled in the OpenCode/Pi worker images (pinned versions).
- Worker-profile `allowGlab` / `allowGh` (default false). When enabled and a team GitLab/
  GitHub connection is attached, the execution environment receives `GITLAB_TOKEN` /
  `GH_TOKEN` (plus host) for CLI tools. Tokens are exposed to shell tools in that execution.
- Worker-profile OpenCode toggles `allowWebSearch` / `allowWebFetch` (default false).
  ORBIT writes OpenCode `permission.websearch` / `permission.webfetch`, preventing
  headless runs from aborting on an interactive Web Search request.

## [0.14.0] - 2026-11-17

### Added

- Agent Teams can attach connections and environment mappings directly
  (`connectionIds`, `envMappingIds`). Team connections are merged into step grants with
  visibility validation; team env mappings are resolved into the execution environment.
  Both are editable in the Agent Team UI.

### Fixed

- Native Agent Team subagents no longer write a per-agent model into OpenCode agent
  files. They inherit the primary agent's resolved provider/model, avoiding missing
  provider API keys in subagents; pipeline teams keep per-step models.

### Added

- Agent Team steps default to a 1-hour timeout (configurable per team via
  `timeoutSeconds`) instead of inheriting the 5-minute agent default.
- Agent Team skill picker has Select all / Clear controls.

### Added

- Read-only Kubernetes connector: ServiceAccount-token or strict static kubeconfig auth,
  namespace/resource allowlists, namespaces/pods/deployments/events list/get and bounded pod
  logs. Example reader RBAC and guide included. Cluster E2E and test-connection remain.

### Multi-team access model

Enterprise (`teams` + `resource_permissions`): access teams, private/team/org visibility,
sharing API/UI, team-scoped worker claims, execution/team-run/approval isolation. Community
installations keep the Default team and org-wide visibility; existing data stays readable
after license expiry, only new team/share writes return `402 license_required`.

### Added

- Access-team owner guide (`docs/guide/access-teams.md`) and a community-license test
  proving team/sharing writes return `402 license_required`.

### Added

- Connections UI renders connector `configSchema` fields (string/number/boolean) for
  connectors other than GitLab and webhook, while keeping advanced JSON editing.

### Security

- Worker claims are now restricted to the authenticated worker's organization. Previously
  the claim query could pick a queued execution from another org.

### Documentation

- Documented Agent Team ownership/visibility and worker-profile team claim/context rules.

### Security

- Approval decisions now require visibility of the underlying execution's agent. Added
  cross-team tests for execution get/events/SSE/cancel and approval lists.

### Added

- Agent Teams now carry owner/visibility and are filtered like other shareable resources.
  Team-run lists join the owning Agent Team; run detail and start require team visibility;
  create/update/delete require manage access.

### Security

- Worker execution endpoints (context, running, events, completion, cancel) now re-check
  that the execution's agent is org-visible or owned by the worker profile's team, and
  enforce the profile's selected agent scope. Knowing an execution ID is not enough.

### Added

- Worker profile create/update rejects referenced agents and skills the caller cannot see,
  preventing a team profile from being configured against another team's resources.

### Changed

- List visibility is now enforced by repository SQL predicates for agents, skills,
  providers, connections, worker profiles, triggers and tool policies. Handlers no longer
  post-filter, and agent totals reflect the visible set.

### Fixed

- Newly created skills, providers, triggers, tool policies and worker profiles now record
  the creating user as owner, so private/team sharing does not lock the creator out.
- Added a second IDOR integration test covering private skills.

### Added

- Connection test endpoint and UI for GitLab/GitHub (`/user` with the stored token) and
  webhooks (reachability probe). Results update connection status/last-checked.

### Added

- Access teams (`teams`) and resource sharing (`resource_permissions`) are license-gated
  premium features. Documented the enterprise access model, the IDOR matrix and the
  cross-team threat.

### Added

- Execution visibility follows the agent's access scope for list/get/events/SSE/cancel and
  approvals. Team workers claim only org-visible or owning-team agents.

### Added

- Worker claims are scoped by the worker profile's owning team: a team worker only claims
  queued executions whose agent is org-visible or owned by that team. Profile-less worker
  tokens keep the existing org-wide behavior.

### Added

- Generic resource sharing: `GET/PATCH /api/v1/sharing/{resource}/{id}` with
  private/team/org visibility, ownership validation and audit. Share dialog on the agent
  detail page (same API works for skills, connections, providers, workers, triggers and
  tool policies).

### Added

- Access team management: `/api/v1/teams` CRUD, members/roles (lead/member/viewer), and a
  Library → Teams UI. Default team protected; team creation makes the creator lead.

### Added

- Access scope for multi-team visibility: agents, skills, connections, providers, worker
  profiles, triggers and tool policies enforce `private | team | org` visibility on
  list/get/update/delete/export; agent execution requires access to the agent and its
  referenced connections. Org owners/admins govern; team leads manage their team resources.

### Added

- Multi-team schema foundation (ADR 0011): `access_teams`, `team_members`, and
  `owner_user_id`/`owner_team_id`/`visibility` on agents, skills, connections, providers,
  worker profiles, triggers and tool policies. Existing rows are backfilled to a Default
  team with `org` visibility; new organizations get a Default team. Behaviour remains
  org-wide until enforcement lands.

### Added

- Connection dialog exposes a first-class **GitLab URL** (deriving `/api/v4` and clone
  URL) and **Webhook URL** instead of requiring raw JSON; advanced JSON remains for the
  other connector fields.

## [0.13.0] — 2026-11-16

### Added

- Dedicated **Library → Environments** page for reusable environment mappings, with
  row-by-row creation (`ENV_VAR` + connection/secret), deletion and a direct link from the
  worker profile editor. Settings no longer owns worker configuration.
- Provider model discovery is clearer: **Fetch models** in the provider dialog, **Test &
  discover** on saved providers, catalog count on OpenAI-compatible cards, and a hint that
  the default model becomes a dropdown after discovery.
- Self-hosted GitLab connection templates (`baseUrl`, `cloneBaseUrl`) and explicit
  `GIT_SSL_CAINFO` for workers and launcher-created pods, so git clone/push trusts a
  private CA as well as API calls.

## [0.12.1] — 2026-11-16

### Added

- Sign-out control in the sidebar user chip, mobile header and Settings. Clears the
  browser token and returns to `/login`; API tokens are unaffected.

## [0.12.0] — 2026-11-16

### Added

- **Agent default task** (`spec.runDefaults.task`): pre-fills manual runs and is used when a
  run omits the task. System instructions remain separate and are never copied into it.
- **Work → Then** shows the outputs configured for the selected agent or team, with a link
  to manage them.
- **Team-scoped outputs**: an output can target an Agent Team and fires once per terminal
  team run. `agentId` and `teamId` are mutually exclusive.
- Worker profiles pinned to an older image tag are flagged in Workers, with a one-click
  **Use platform tag** and a Relaunch action for active profiles.

### Fixed

- Worker launches default to active instances only; stopped/failed launches are behind
  **Show history** and have a Relaunch button.
- Launcher RBAC splits `pods/log` into its own `get`-only rule and drops unused `patch` on
  Deployments/Jobs, satisfying RBAC escalation scanners.
- Output webhook labels are explicit per kind (Slack/Mattermost incoming webhook vs generic
  webhook).

## [0.11.0] — 2026-11-16

### Added

- Reusable environment mappings (`/api/v1/env-mappings`) attachable to multiple worker
  profiles; Settings library + worker multi-select; inline mappings override attached ones.
- Worker profile changes that need a restart mark the launch `relaunchRequired`. Saving
  with a live worker asks **Save only / Save & relaunch** and warns that running agents may
  be interrupted.
- Outputs API (`/api/v1/outputs`) with Slack, Mattermost and generic webhook delivery,
  durable outbox retries and a test endpoint. Outputs page with create/edit/test/delete;
  SSRF/HMAC hardening remains in #28.

### Fixed

- Launcher-created workers now receive the chart's custom CA Secret and
  `SSL_CERT_FILE`/`REQUESTS_CA_BUNDLE`/`NODE_EXTRA_CA_CERTS`. This fixes
  `UNABLE_TO_GET_ISSUER_CERT_LOCALLY` when an OpenCode worker calls a provider signed by a
  private CA (#40).

- Execution Output card is width-constrained; long output wraps/scrolls instead of widening
  the page (#39).
- Launcher ServiceAccount can create/read/delete Deployments and Jobs on clusters that
  enforce RBAC (namespaced least-privilege Role).

### Changed

- Agent Studio and worker profiles use provider model catalogs: the model is a select when
  the provider exposes `settings.models`, with "Provider default"/custom fallback. Worker
  profiles now list ORBIT-managed and harness-managed providers.
- Added the ORBIT wordmark/icon/social preview, README header and matching web favicon.

## [0.10.0] — 2026-11-16

### Added

- **Offline enterprise licensing**: Ed25519-signed JWS license, compiled-in public keys,
  expiry + 30-day grace, feature flags and limits. No installation ID, activation call or
  network access; `ORBIT_LICENSE` / `ORBIT_LICENSE_FILE` (default
  `/etc/orbit-license.jwt`) with 60s hot reload.
- **License enforcement**: `custom_roles` feature gate plus seats, agents, enabled worker
  profiles and executions/24h limits (80% warnings, hard cap at 100%). Status, usage and
  warnings in `GET /api/v1/license`, `/api/v1/meta` and **Settings → License**.
- **Vendor signing tool**: `services/license-cli` (`keygen`, `sign`, `public-key`), offline
  only. Vendor public key `orbit-2026-01` is embedded; the private key lives outside the
  repository.
- **Documentation**: task-oriented `docs/guide` (agents, teams, worker profiles, skills,
  RBAC, licensing, tool policies, providers), owner and vendor licensing guides, ADR 0010
  and a trademark/branding policy.
- Helm `license.existingSecret` / `license.key` / `license.value`.

### Fixed

- Release builds ignore `ORBIT_LICENSE_PUBLIC_KEYS`; only compiled public keys are trusted,
  closing the self-signing bypass. Debug builds retain the dev key for local testing.
- Helm upgrades from pre-0.9 values with `--reuse-values`: the new `license` block is
  optional and PostgreSQL/NATS security values fall back to safe defaults (no nil and no
  accidental root execution).
- Licensing CLI added to the Docker dependency-cache layers.

## [0.9.1] — 2026-11-16

### Changed

- Long-lived worker launches now create a **Deployment** instead of a bare Pod, so
  Kubernetes recreates workers after node drains, evictions and maintenance. Single
  execution launches stay Jobs. The worker id remains stable across restarts.
- Launcher status/stop/logs are workload-aware (Deployment, Job and legacy Pods) and logs
  are read by the `orbit.launch-id` label.
- The shell shows the signed-in user (avatar, display name, role) next to the theme
  toggle on desktop and mobile, linking to Settings (#23).

### Fixed

- Worker OOM kills are detected for Kubernetes and Docker (`OOMKilled`/exit 137) and
  surfaced as a failed launch with the memory limit and a remediation hint. Running
  executions on that worker are failed with a `worker_oom` event instead of hanging until
  timeout (#24).

## [0.9.0] — 2026-11-16

### Added

- Worker profiles have an explicit agent scope: **All agents (dynamic)** includes agents
  created later; **Selected agents** keeps a fixed list. Migration `0022` backfills
  existing profiles. The worker session/claim no longer relies on empty `agentIds` to mean
  "all" implicitly.
- Worker profiles have typed CPU/memory requests and limits plus a workspace size
  (`resources.requests`, `resources.limits`, `resources.workspace`). Values are validated
  (quantities, request ≤ limit) and defaulted when omitted.
- The launcher applies those resources to Kubernetes Pods/Jobs and Docker containers
  (`--cpus`/`--memory`); profile bootstrap output includes them.
- Worker profiles default to the platform image tag (`ORBIT_IMAGE_TAG`, set by the chart to
  the release `appVersion`) instead of `latest` when no tag is provided.
- Provider models: `POST /api/v1/providers/probe` probes an unsaved config; a successful
  probe on a saved provider persists discovered models to `settings.models`. The provider
  dialog can test the connection before saving, fills the default model and catalog, and
  OpenAI-compatible providers now support a model catalog.

### Changed

- Agent Studio no longer exposes unused `memoryMb` / `cpuMillis` as worker sizing; the
  card is labelled **Execution limits** (timeout, concurrency, max output tokens).
  Worker sizing belongs to the worker profile.

### Added

- **OIDC group → role mapping** (issue #18): `roleClaim`, `groupRoles` and `syncRoles`
  via env, Helm values and Settings. The most privileged mapped role wins; a token
  without the claim never downgrades an existing user.
- **Custom roles** (issue #15 foundation): org-scoped named permission sets with
  `/api/v1/roles` CRUD, user assignment by role name, and permission resolution at
  authentication time. Built-in roles remain virtual. Resource-level permissions,
  shared connections, quotas and license gating are still open.

- **Tool policy layer** (issue #19): org and per-agent rules with tool/capability/effect/
  connection/path/command matchers, deterministic `allow | require_approval | deny`
  evaluation, and argument-level restrictions that cannot weaken autonomy or grants.
- Effective rules are delivered in the worker execution context; the worker broker
  enforces them for connector tools and exposes `POST /policy` for native harness hooks
  (Claude Code `PreToolUse`, OpenCode hooks). Native tools default to `require_approval`.
- `GET/POST /api/v1/tool-policies` and `PATCH/DELETE /api/v1/tool-policies/{id}` plus
  migration `0019_tool_policies.sql`, audit events and approval reason/impact fields.

## [0.8.4] — 2026-11-16

### Fixed

- OIDC browser discovery and authorization-code token exchange now use the shared
  custom-CA HTTP client. They previously built plain `reqwest` clients, so a private CA
  (for example Dex behind an internal CA) worked for `curl` and JWKS validation but the
  login flow failed TLS.

## [0.8.3] — 2026-11-16

### Fixed

- Rust HTTP clients now load **every** certificate in the configured CA bundle
  (`SSL_CERT_FILE` / `REQUESTS_CA_BUNDLE` / `NODE_EXTRA_CA_CERTS`). `reqwest` with
  `rustls-tls` ignores the system store and previously only the first PEM block was
  added, so an OIDC provider signed by a later certificate in the bundle failed TLS
  while `curl` worked. Mixed bundles fall back to per-block parsing and failed reads are
  logged.
- The web container now exports `NODE_EXTRA_CA_CERTS` (and `SSL_CERT_FILE`) when
  `caCertificates` is enabled, so Node-side OIDC discovery/token exchange also trusts
  the custom CA.

## [0.8.2] — 2026-11-16

### Fixed

- Bundled NATS runs as the unprivileged `nats` user (1000) instead of root, so the pod
  is admitted under the restricted Pod Security profile.

## [0.8.1] — 2026-11-16

### Changed

- Every chart workload is now consistent with the Kubernetes **restricted** Pod
  Security profile: `runAsNonRoot`, `allowPrivilegeEscalation: false`,
  `capabilities.drop: [ALL]`, `seccompProfile: RuntimeDefault`.
- The launcher container gets a security context, a writable `/tmp`, `HOME=/tmp` for
  kubectl's cache and the chart's `imagePullSecrets`.
- The bundled PostgreSQL no longer runs as root or adds `CHOWN`/`SETUID`/… capabilities;
  it runs as the upstream `postgres` user (999) with `fsGroup: 999`. Use a managed
  database in production; its data directory must be writable by that user/group.
- NATS and the web container state `runAsNonRoot` explicitly.

### Fixed

- The launcher now emits restricted-PSS-compatible Pods and Jobs for platform workers
  (`runAsNonRoot`, RuntimeDefault seccomp, no privilege escalation, all capabilities
  dropped). OpenCode/Pi get writable emptyDir mounts for their home data.
- `externalDatabase` key names fall back to `host`/`port`/`dbname`/`user`/`password`
  when `--reuse-values` comes from an older chart.

## [0.8.0] — 2026-11-16

### Added

- `externalDatabase.existingSecret` accepts an operator-managed PostgreSQL Secret (for
  example a CloudNativePG application Secret). With `urlKey` empty the API composes the
  URL from `host`, `port`, `dbname`, `user` and `password` (`ORBIT_DATABASE_*`), with
  percent-encoding and configurable `sslMode`. Set `urlKey: uri` to use a pre-composed
  URL instead. The chart omits `database-url` from its own Secret in that case.
- `CHANGELOG`/chart version aligned so a release tag publishes every image the default
  chart needs (launcher and harness workers included).

### Changed

- **Workers are launched from profiles by default.** The chart enables `launcher`
  (`launcher.enabled=true`) and no longer requires a worker token to install; the API
  mints a scoped token per launch and revokes it on stop.
- Fixed worker Deployments are opt-in (`worker.enabled=false` by default). Enabling one
  still requires `worker.token`.
- `launcher.token` is generated by the chart and reused from the release Secret when
  empty. Set it explicitly for GitOps or when `secrets.create=false`.
- On first start the API seeds one launchable mock profile (`Platform worker (mock)`)
  when a launcher is configured (`platform.seedWorkerProfile`, `ORBIT_SEED_WORKER_PROFILE`).
  Generated profile images follow `ORBIT_IMAGE_PREFIX` / `ORBIT_IMAGE_TAG`, which the
  chart sets to its registry and release tag.
- Worker, OpenCode/Pi worker, launcher and API pod templates carry a `checksum/config`
  annotation so token/secret changes roll the pods.
- The launcher inherits the first `imagePullSecrets` entry for Pods it creates when
  `launcher.imagePullSecret` is empty.

### Fixed

- `scripts/deploy.sh` no longer claims to issue tokens; it enables the fixed worker only
  when a token exists and leaves the launcher token to the chart.
- Chart docs no longer tell operators to pass `worker.token` for a default install.

## [0.7.0] — 2026-11-13

The release that turns ORBIT into a usable self-hosted platform: guided work creation,
automatic issue dispatch, multi-repository teams, memory, and a hardened release
pipeline.

### Added

**Work creation**
- New **Work** wizard (`/work`) that walks through *When → Where → Who → What → Then →
  Summary* and reads the choices back before creating anything.
- Optional work name, shown as the title of the execution instead of the agent name.
- Harness selection is honoured: choosing a harness filters the agents to that harness
  and is passed to the execution as a harness override.
- When no worker profile exists for the chosen harness, one is created, enabled and
  launched automatically.

**Agent Teams**
- Durable work queue with deduplication per `(teamId, externalKey)`.
- Background **dispatcher** in the API: per-team Postgres advisory lock, GitHub/GitLab
  issue listing, label-based claiming, max items per poll, `autoRun`, and last
  poll/error tracking.
- **Close the loop**: on success the issue gets a comment with PR/MR links and the done
  label; failures apply the failed label or release the claim for a retry.
- Retry / requeue / cancel actions for queue items (API + UI) and an attempts policy.
- **Multi-repository workspace**: `repositories[]` with `connectionId`, `path`,
  `primary` and `branch`, checked out sequentially with path-traversal validation and a
  manifest in the prompt. Git tools accept a `repository` argument.
- **Model selection per agent**: a team-level model override plus a per-step override;
  each agent otherwise uses its own model.
- Work source configuration (provider, connection, repository/project/group, labels,
  max items/attempts, poll interval, auto-run).

**Harnesses and providers**
- Platform-managed OpenAI-compatible providers now work with **OpenCode** (written into
  `opencode.json` with base URL, headers and a leased credential) and **Pi**
  (`OPENAI_API_KEY` / `OPENAI_BASE_URL` plus `--provider openai`).
- Harness override per execution (agent teams and the Work wizard).
- OpenCode bumped to **v2.3.0**, Pi to **v1.5.2**.
- Dedicated **`orbit-worker-pi`** image and Helm `piWorker` deployment.

**Skills and memory**
- Skill scripts are materialized executable (`chmod +x`) and validated by extension
  (`.sh`, `.bash`, `.py`, `.js`, `.ts`, `.rb`, `.pl`, `.go`) with per-file (100 KB) and
  total (1 MB) limits.
- Skills page supports uploading files and editing the bundled-file map.
- **Agent memory**: short-term and summary memory stored per agent, injected into the
  execution payload, and pruned hourly.

**Workers and execution plane**
- **Environment variable mappings** on worker profiles: map ORBIT connections/secrets to
  environment variables, resolved by the API and injected at worker start.
- Select-all / clear for profile agents and skills; image tags default to `latest`.
- Kubernetes **Job-per-execution**: single-execution launches run as a Job with
  `restartPolicy: Never`, `backoffLimit: 0` and a 300s TTL; long-lived profiles stay Pods.
- `orbit-worker` is a single binary; the MCP stdio bridge is the `mcp-broker`
  subcommand, so custom images only need one executable.
- Custom worker image guide, with binaries published per GitHub release.

**Platform**
- **OIDC configurable in Settings**, merged over environment values and applied at API
  startup.
- **Custom CA certificates**: the Helm chart mounts a CA bundle into every workload and
  sets `SSL_CERT_FILE` / `REQUESTS_CA_BUNDLE` / `NODE_EXTRA_CA_CERTS`; all Rust HTTP
  clients trust the bundle.
- **Dark/light theme** with a sidebar toggle, persisted and applied before hydration.
- Execution history filtering (active/archived/all) for executions, team runs and worker
  launches; terminal records can be archived and old runs pruned by age.
- Human-readable execution timeline (event-kind badges) and input/output panels that
  render text with a **Show raw JSON** toggle.
- Navigation grouped into Work / Library / Operations; Skills promoted to the top level;
  Connections renamed to **Connectors**.
- Unified provider picker in Agent Studio: one grouped dropdown that sets harness-managed
  or platform management automatically.
- Long-running execution mode selectable for agents (24/7).

**Delivery**
- GitHub Actions CI on push/PR/tags: rustfmt, clippy, tests (with PostgreSQL), cargo
  audit, pnpm audit, trufflehog, container builds for all six images, and release
  binaries for tagged versions.
- Helm chart image tags default to `.Chart.AppVersion`, matching the images CI builds for
  a release; the stale `api.tag` was removed.
- Docs rewritten and genericized (no environment-specific hosts or registry addresses);
  added a threat model, a documentation index, an architecture diagram that includes the
  Pi worker, and a release guide.

### Changed
- Workers consolidated to one binary (`orbit-worker` + `mcp-broker` subcommand).
- Container images are published to GHCR; Dockerfiles run `apt-get upgrade` and build for
  `linux/amd64`.
- Chart defaults now target local/test clusters (`platform.environment=development`,
  bundled PostgreSQL/NATS, dev auth) and generic registry/host names.

### Fixed
- Archiving an already-archived agent is idempotent instead of returning
  `cannot transition agent from archived to archived`.
- Archived agents are hidden from the default list and the dashboard, and can be restored
  or deleted permanently.
- Cursor round-trip test no longer fails on timestamp precision.
- Hard delete blocked by a foreign key now returns a clear conflict instead of a generic
  storage error.
- Stale service-worker caching removed so UI updates appear after a deploy.
- `deploy.sh` reuses existing worker/launcher tokens and sets the CORS and public base URL
  from the ingress host.

### Known limitations
- GitHub/GitLab **writes** still need live end-to-end verification.
- Claude Code and generic harness adapters are registered but fail closed.
- Inbound webhook verification and X posting are not implemented.
- Parallel subagents and conditional workflow branching are not implemented.
- Enterprise RBAC, quotas, shared connections and the marketplace are not started.

## [0.6.0] — 2026-11-10

### Added
- Native OpenCode **Agent Teams** (primary + native subagents) and execution-level
  skills.
- GitHub coding capabilities through the tool broker: repo checkout/commit/push, pull
  requests, checks, issue updates.
- **GitLab** connector: projects, group issues, boards, issues, merge requests,
  pipelines, repository actions.
- **Worker launcher** (`orbit-launcher`) for Docker and Kubernetes, with single-profile
  launch reuse and namespaced Pod RBAC; the control plane never receives cluster or
  Docker credentials.
- Connection editing with credential rotation, and worker profile editing.
- **OIDC web login** (Authorization Code + PKCE) for Dex and Keycloak.
- Agent Team repository/branch settings and automatic worker launch.
- Per-run L4 auto-approve override and execution grouping by Agent Team run.

### Changed
- Native Agent Teams are restricted to OpenCode; Pi uses pipeline mode.
- Repository checkout is skipped when no repository is configured.
- Connection capabilities and write approvals are presented in human-readable form.

## [0.5.1] — 2026-11-09

### Added
- Optional launcher service with Docker and Kubernetes drivers, protected by an internal
  launcher token.
- Durable `worker_launches` records with status, runtime id, worker id and errors.
- Workers UI: Launch, Stop, status and last-200-lines logs.
- Helm launcher Deployment, namespaced Pod RBAC and launcher token plumbing.

### Changed
- Worker launches use profile-scoped, per-launch tokens revoked on stop.
- The launcher is opt-in; without it the API returns `launcher_unavailable`.

## [0.5.0] — 2026-11-08

### Added
- Scoped **worker tokens** (`orbit_wk_…`), stored as SHA-256 hashes with
  organization/profile/harness scoping, revocation and last-used tracking.
- Worker API: session, heartbeat, claim, execution context, running, events, completion,
  cancellation, approvals, audit and connector credential leases.
- Worker token administration endpoints (list, create, revoke).

### Changed
- Workers no longer receive `ORBIT_DATABASE_URL`, `ORBIT_NATS_URL` or
  `ORBIT_MASTER_KEY`; they use `ORBIT_API_URL` + `ORBIT_WORKER_TOKEN`.
- Scheduled triggers and orphaned-execution reaping moved into `orbit-api`.
- Per-execution containers inherit the worker token instead of database credentials.

### Removed
- Worker-side scheduler, reaper and direct PostgreSQL/NATS event publishing.

## [0.4.0] — 2026-11-07

### Changed (breaking)
- Renamed the agent-framework concept from **runtime** to **harness** across domain,
  database, API, worker, profiles, UI and docs.
- Database: `runtimes` → `harnesses`, `runtime_kind` → `harness_kind`, `runtime_id` →
  `harness_id`, `worker_heartbeats.runtimes` → `harnesses`; agent specs
  `spec.runtime` → `spec.harness`; provider kind `runtime_managed` →
  `harness_managed`.
- API: `/api/v1/harnesses`; `runtime`/`runtimeKind` → `harness`/`harnessKind`;
  `harnesses:read` permission; regenerated TypeScript client.
- Env: `ORBIT_WORKER_HARNESSES`, `ORBIT_EXECUTION_IMAGE_<HARNESS>`; profile field
  `harnessKind`.

### Added
- ADR-0008 defining harness/worker/sandbox/provider/model terminology and the
  worker-token + launcher design.

## [0.3.0] — 2026-11-05

### Added
- **Skills library**: organization-scoped `SKILL.md` packages with supporting files,
  versioning, CRUD API/UI and audit; attachable to agents in Agent Studio.
- Skill materialization into `.pi/skills/<slug>` and `.opencode/skills/<slug>`.
- **Worker profiles**: pin harness, image/tag, target, execution driver, agents, skills,
  provider/model and an external auth secret reference; workers claim only their agent
  allowlist and materialize profile skills.
- Bootstrap generator (`/worker-profiles/{id}/bootstrap`) for Docker, Compose and
  Kubernetes.
- **Pi harness adapter** (tested against Pi 1.5.0): headless JSON, sessions, read-only
  tools at L1/L2, cancellation/timeout and `.pi/mcp.json` broker bridge generation.
- Pi worker image and `make worker-pi` host runner.
- `GET /api/v1/workers` and the Active workers view.

### Changed
- Skills are validated (slug, required SKILL.md, safe relative files) before persistence.

## [0.2.1] — 2026-11-03

### Added
- `harness.placement` on agents (`auto`, `local`, `docker`, `kubernetes`), editable in
  Agent Studio; workers advertise a target so the claim query only takes `auto` or
  matching-target executions.
- `GET /api/v1/workers` with target, hostname and liveness.
- Queued executions get a timeline event and an in-UI diagnostic about matching workers.
- Worker target defaults: host native `local`, Compose/Docker `docker`, Kubernetes
  `kubernetes`.

### Fixed
- Reaper grace uses claim time instead of creation time, so retried queued executions are
  not reaped before their worker writes a heartbeat.
- `/api/v1/workers` was missing from the router.

## [0.2.0] — 2026-11-02

### Added
- **Approvals UI**: pending queue with agent/execution context, argument preview,
  approve/reject with comment, recent decisions, navigation badge and dashboard banner.
- **Worker lease and reaper**: `worker_heartbeats`; stale running executions fail with a
  diagnostic and their pending approvals expire.
- **Per-execution Docker containers** (`ORBIT_EXECUTION_DRIVER=docker`) running the worker
  in single-execution mode with its own workspace, broker and heartbeat.
- Real GitHub read verified end-to-end: OpenCode → MCP → broker → GitHub `issues.list`.

### Changed
- Execution timelines hide reasoning, step and usage noise by default; "show verbose"
  reveals the raw stream.
- OpenCode `PWD` is pinned to the per-execution workspace; stderr diagnostics are gated
  behind `debugLogs`.

## [0.1.4] — 2026-11-01

### Added
- Architecture drawings (SVG/PNG) and Mermaid diagrams for context, execution sequence,
  broker policy path, domain model and deployment topology.

### Fixed
- Agent pages crashed with `crypto.randomUUID is not a function` when served over plain
  HTTP. Added secure-context-safe `randomId()` / `copyText()` helpers with fallbacks.

## [0.1.3] — 2026-10-31

### Added
- **OpenCode runtime execution** (`opencode run --standalone --format json`): NDJSON event
  mapping, session capture/resume, cancellation via process-group termination, per-
  execution workspace and `AGENTS.md` instructions. Tested against OpenCode v2.2.5.
- Separate `orbit-worker-opencode` image and Helm Deployment; credentials imported from an
  `opencode auth export` Secret by an init container.
- **X read connector**: `posts.search` hydration with untrusted `externalContext`.
- Agent Studio connection picker and an execution payload/query field.

### Fixed
- Agent detail no longer crashes when a connector binding has a null `connectionId`.
- OpenCode worker gets writable XDG directories and imports auth before start.

## [0.1.0] — 2026-10-29

### Added
- Monorepo: Rust workspace (`crates/*`, `services/*`), pnpm workspaces (`apps/*`,
  `packages/*`) and a generated OpenAPI TypeScript client.
- **Domain** (`orbit-domain`): versioned `orbit.io/v1` agent definitions with semantic
  validation, autonomy levels 1–4, capability evaluation, execution state machine and
  keyset pagination cursors.
- **Contracts** (`orbit-contracts`): harness adapter trait with capabilities,
  lifecycle, execute/resume, streaming events, cancellation and typed errors; provider
  contracts with explicit compatibility flags; connector manifest/capability/effect
  model; event envelope and subject filters.
- **Persistence** (`orbit-store`): PostgreSQL schema with migrations, org scoping, keyset
  pagination, atomic execution claiming and terminal-state guards.
- **Security** (`orbit-security`): OIDC JWT validation with JWKS caching, hashed API
  tokens, role/permission matrix, AES-256-GCM secret store with reference-bound AAD.
- **Events** (`orbit-events`): `EventBus` abstraction with in-memory and NATS JetStream
  drivers; PostgreSQL remains the source of truth.
- **Harness registry** (`orbit-harness`): mock harness (streaming, cancellation,
  timeouts), OpenCode adapter scaffold and registered descriptors for Claude Code, Pi and
  generic, plus a shared contract test harness.
- **Control-plane API**: health/readiness/metrics, OpenAPI 3.1 + Swagger UI, agent
  CRUD/versioning/export/activate/pause, manual executions with idempotency, concurrency
  and rate limits, execution events and SSE replay, harnesses, providers, connectors,
  connections, triggers, dashboard, audit log, API tokens and user/org endpoints.
- **Execution-plane worker**: durable queue polling, concurrency limiting, harness
  dispatch, incremental event persistence, cancellation watcher and timeout enforcement.
- **Frontend**: Next.js App Router + Tailwind + shadcn-style components, TanStack Query,
  Zod schemas, typed client, mobile-first shell and PWA assets.
- **Deployment**: Dockerfiles (multi-stage, non-root), a Compose stack and a Helm chart.
- **Documentation**: architecture, domain model, harness/provider/connector contracts,
  events, API design, ADRs 0001–0007, local development, testing and deployment guides.

### Known limitations
- The OpenCode adapter validated configuration and performed a real CLI preflight but did
  not execute tasks yet.
- Claude Code, Pi and generic harnesses were descriptor-only and failed closed.
- Connector invocation, OAuth flows, webhook verification and approvals were not
  implemented.
- Per-execution isolation was not implemented; the mock harness ran in the worker process.
- The web app did not implement the browser OIDC login flow; dev auth was the supported
  local mode.
