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
