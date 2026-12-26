# Concepts

ORBIT runs AI agents on machines you control and decides what each agent may do. This
page names the parts and follows one run through them. Every word here is also in
[Words ORBIT uses](glossary.md).

```text
  You                ORBIT (control plane)            Worker (your machine or cluster)
  ---                ---------------------            --------------------------------
  Start work  ---->  1. stores the run as Queued
                     2. hands it to a free worker --> 3. the harness starts with the
                                                         agent's instructions and task
                                                      4. the harness asks the MODEL
                                                         what to do next
                                                      5. the agent asks for an outside
                                                         action; the tool broker checks
                                                         CONNECTION, allowed capability
                                                         and AUTONOMY LEVEL
  Approve or  <----  6. shows the APPROVAL    <----      a write at level 3 waits here
  reject      ---->     and passes on the     ---->   7. the action runs, or is refused
                        decision
  Read the    <----  8. keeps the timeline    <----   8. the worker reports each step
  result                and the result
```

An **agent** is a named helper with instructions, a model and the outside services it may
reach ([Agents](agents.md)). The **model** is the language model it thinks with, and it
comes from a [model provider](providers.md). A **worker** is the process that does the
work, through a harness such as OpenCode, Pi or Claude Code; ORBIT itself never runs agent
work ([Workers](worker-profiles.md)). A **connection** is your account on an outside
service such as GitHub, with the credential ORBIT stores for it
([Connections](connections.md)). The **autonomy level**
says how far the agent may go: levels 1 and 2 never write, level 3 writes only after a person
approves, level 4 writes within what is allowed, unless the agent is set to ask for every
write ([Autonomy](agents.md#autonomy)). An **approval** is the pause in which a person sees the
exact action and approves or rejects it ([Approvals](approvals.md)).

One run goes like this. You start work, and ORBIT stores an execution, the record of this
run, as Queued. A worker that offers the right harness takes it and the harness asks the
model what to do. Each time the agent wants to act on an outside service, the tool broker
on the worker checks the connection, the agent's allowed capabilities and its autonomy
level, and asks ORBIT for an approval when one is needed. You follow every step on the
execution's timeline ([Executions](executions.md)).

Next: [Run ORBIT locally](../development/local.md), then [Your first hour](first-hour.md),
[From the demo to a real run](first-real-run.md) and
[From an issue to a pull request or merge request](issue-to-change.md), in that order. When
a run does not do what you expected, open [Troubleshooting](troubleshooting.md).
