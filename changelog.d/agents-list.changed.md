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
