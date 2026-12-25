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
