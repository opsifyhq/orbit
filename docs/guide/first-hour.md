# Your first hour

This page takes you from a fresh installation to two runs of your own agent. It needs no
model key and no outside account. The quick-start worker uses the **mock harness**, which
only simulates a run: no model is called and the answer is canned. That is enough to
learn the screens. For real work, continue with
[From the demo to a real run](first-real-run.md).

You need the Owner role for the steps that start a worker. On a new local installation
you are the Owner.

## 1. Start ORBIT (10 minutes, mostly waiting)

Follow [Run ORBIT locally](../development/local.md). One command builds and starts
everything and prints a link. Open the link. This stack has no sign-in.

## 2. Look at the Overview (2 minutes)

**Overview** is the first entry in the sidebar. **Get your first agent running** is a
checklist in the order you need it: worker, model, connection, agent, first run. Each open line has a
button or link that does it, or says who can, and the pages it opens link back to the
steps. The list leads to a run that calls a model, so it stays open while you only have
simulated runs. **Hide** puts it away; **Show them** brings it back.

1. **Worker.** The quick start brings a mock worker online, so the line says only simulated
   runs work now. That is enough for this page. If it says no worker is online, choose
   **Add a worker**, pick the mock harness under **Harness** and choose **Start worker**.
   When ORBIT cannot start workers itself, the button is **Create and show the command** and
   you run the command yourself. See [Workers](worker-profiles.md#add-a-worker).
2. **Model.** The mock harness calls no model, so you need none for a simulated run.
3. **Connection.** Optional: only needed when an agent works in GitHub, GitLab or another
   service. Skip it for this page.

## 3. Create an agent (5 minutes)

1. Choose **New agent** on the checklist or under **Agents**. **Guided setup** opens.
2. Under **Start from**, choose **Read-only assistant**. The answers below are filled in.
   Change the first answer to say what you want it to do.
3. Choose **Draft without AI**. ORBIT builds a draft from your answers. No model is
   called.
4. Read **Review your agent**. The name comes from your description. Change it if you
   like.
5. Choose **Create agent**.

You land on the agent's page. A notice says the agent is created and what it can do now:
it can read and report, it cannot change anything, and it runs when someone starts it.

**Set everything myself** on the New agent page opens Agent Studio, the full form, for
the day you need every setting. See [Agents](agents.md).

## 4. Run it (3 minutes)

1. On the agent's page choose **Run agent** at the top.
2. Type a task in **Task**, for example "Summarize what you can do in three lines."
3. **Harness** already shows the mock harness when that is the only one with a worker
   online. The list says for each harness whether it has one.
4. Choose **Run agent**.

The run page opens. From top to bottom it shows:

- The status. **Queued** means no worker has taken the run yet. **Running** means a
  worker has it. **Succeeded**, **Failed** or **Cancelled** is the end.
- A notice **Simulated, no model was called**, because this ran on the mock harness. While
  the run waits, it says that it will be simulated.
- **Output**: what the agent returned.
- **Timeline**: what happened, in order.
- **Technical details**, closed. Ids and worker details are here when someone asks for
  them.

If the run stays **Queued**, no worker is online for the harness you chose. The page says
so and says how to get a worker, or whom to ask. See
[A run stays Queued](troubleshooting.md#a-run-stays-queued).

## 5. Run it again with a changed task (3 minutes)

On the run page there are two buttons:

- **Follow up** asks a new question and gives the agent the previous output. Type the new
  task and choose **Start follow-up**. It keeps the harness of the first run.
- **Run again** repeats the same task unchanged.

Choose **Follow up**, type "Now say it in one line.", and choose **Start follow-up**. The
new run links back to the first one.

**Executions** in the sidebar lists both runs. The row shows the agent, the status and
the task.

## 6. Change the agent (5 minutes)

1. Open the agent and choose **Edit**. Agent Studio opens.
2. Open **Instructions** and add a rule, for example "Always answer in bullet points."
3. Choose **Save changes**. The version number on the agent's page goes up by one.
4. Run it again and compare.

Each save is a new version, and a run records the version it used.

## What you have not seen yet

- **A real model.** [From the demo to a real run](first-real-run.md) adds a model
  provider and a worker for a real harness.
- **An approval.** An agent at autonomy level 3 stops before it changes something outside
  ORBIT and waits under **Review**, then **Approvals**. The seeded agent **Demo: Notes Keeper** shows this
  without a model: run it on the mock harness, then approve or reject what it asks. See
  [Try it with the demo](approvals.md#try-it-with-the-demo).
- **A connection.** An agent reaches GitHub, GitLab or another service only through a
  connection you give it. See [Connections](connections.md).
- **Other people.** See [People and roles](people.md).

If a word is new, [Words ORBIT uses](glossary.md) explains it in one sentence.
