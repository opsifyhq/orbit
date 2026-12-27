# Words ORBIT uses

One word per thing, the same in the app and in this handbook. The first list is all you
need on day one. The second list is for when you set up or run ORBIT for others.

## Day one

| Word | What it means |
|---|---|
| **Agent** | A named helper with instructions, a model and a set of things it may reach. You create it once and give it tasks. |
| **Instructions** | The standing text that tells an agent how to behave, whatever the task. |
| **Task** | What you ask an agent to do this time. |
| **Execution** | One time an agent worked on a task: what it was asked, what happened and what it returned. "Run" is the verb and the button, and a short word for it in a sentence; titles, labels and the ID say execution. |
| **Model** | The language model an agent thinks with. |
| **Connection** | Your account on an outside service (for example GitHub, GitLab or a Kubernetes cluster), with the credential ORBIT stores for it. An agent reaches a service only through a connection it was given. |
| **Autonomy level** | How far an agent may go: 1 Observe (read only), 2 Recommend (propose, never write), 3 Prepare (write only after a person approves), 4 Autonomous (act within what is allowed). |
| **Approval** | A pause before an agent changes something outside ORBIT. A person sees the exact action and approves or rejects it. |
| **Worker** | The process that does the work of an execution. Without a worker online, an execution waits in the queue. |
| **Role** | What a person may do in ORBIT: Owner, Admin, Operator or Viewer. See [what each role can do](rbac.md#what-each-role-can-do). |

## When you set ORBIT up

| Word | What it means |
|---|---|
| **Harness** | The program a worker uses to drive the model: OpenCode, Pi, Claude Code, or the mock harness that only simulates. An execution needs a worker that offers the chosen harness. |
| **Worker setup** | What a worker runs and where: its harness, where it starts and which agents it may take work from. The API calls this a worker profile (`workerProfile`). |
| **Worker variables** | A named set of variables handed to a worker when it starts. The API calls a set an env mapping (`env-mappings`, `envMappingIds`). |
| **Model provider** | Where models come from: an endpoint with a credential, or a harness that signs in by itself. |
| **Connector** | A kind of outside service ORBIT knows how to talk to. A connection is one account on a connector. |
| **Capability** | One thing an agent may do through a connection, such as reading issues or opening a pull request. You tick capabilities on the agent, and a connection can limit them. |
| **Tool broker** | The part of the worker that every action on a connection goes through. It checks the capability, the autonomy level and the tool policies, and asks for an approval when one is needed. |
| **Control plane** | The part of ORBIT that stores agents, runs and decisions: the API and its database. It never does agent work itself; workers do. |
| **Timeline** | The list of steps on an execution's page, in the order they happened. |
| **Schedule** | A time at which an agent or agent team starts by itself, such as every weekday at 08:00. All of them are under **Executions → Schedules**. |
| **Notification** | A message ORBIT sends to Slack, Mattermost, Telegram, email, an S3 bucket or a webhook when an execution ends or an approval waits. The API calls this an output. |
| **Agent team** | Several agents working on one goal, in turn or side by side. |
| **Access team** | A group of people who share agents, connections and other resources. Not an agent team. |
| **Guided setup** | The short way to create an agent: a few plain questions, a draft to review, then Create. It works without a model provider. |
| **Agent Studio** | The full form for an agent, with every setting. "Set everything myself" and "Edit" open it. |
| **Skill** | A reusable set of instructions and files an agent can be given. |
| **Change** | A proposed edit to an agent or a skill, waiting for review, under **Changes**. |
| **Auto mode** | An optional setting that lets a model decide some approvals in place of a person. |
| **Audit log** | The record of who changed what in this organization. |
| **Launcher** | The service that starts workers for ORBIT on Docker or Kubernetes. |

## Words the API keeps

Routes, API fields and database names did not change when the screens did. Where a
screen says "notification", "worker setup" or "worker variables", the API still says
`output`, `workerProfile` and `envMapping`. The decision is recorded in
[ADR 0030](../decisions/0030-interface-vocabulary.md).
