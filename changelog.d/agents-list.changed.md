- Bulk agent delete (`POST /api/v1/agents/bulk/delete`) now deletes only archived agents;
  any other agent is refused with `conflict` ("archive it before deleting it permanently"),
  matching the single-agent action in the web app. **Upgrade:** scripts that bulk-delete
  active, draft or paused agents must archive them first (`POST /api/v1/agents/bulk/archive`).
