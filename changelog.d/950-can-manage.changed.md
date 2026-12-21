- An agent, a skill and a connection tell the caller whether they may change it
  (`canManage` on `GET /api/v1/agents/{id}`, `GET /api/v1/skills/{id}` and the connection
  list), and the web app no longer offers Edit, Pause, Archive, Delete, memory changes,
  version restore or A2A publishing on an item the platform would refuse (#950 U7). Who
  may change what is unchanged.
