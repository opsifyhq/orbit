- The access chosen for a new agent, skill, connection, model provider, worker setup,
  worker variable set or Agent Team is saved with the item, in one request (#1021). The
  web app created the item first and set its access with a second request, so an item
  meant to be private was visible to the organization for a moment, and stayed so when
  the second request failed. The create requests take `visibility` and `ownerTeamId` as
  query parameters, under the rules of the sharing endpoint; the sharing endpoint now
  answers a team that does not exist like one the caller is not in. Without the
  parameters nothing changes. See
  [access of a new item](docs/guide/access-teams.md#access-of-a-new-item).
