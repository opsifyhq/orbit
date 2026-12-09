- An archived worker launch can be restored: `POST /api/v1/worker-launches/{id}/unarchive`,
  and **Restore** on the Archived view of the Workers page. "Archive all ended" archives
  every ended launch in one step.
- `GET /api/v1/worker-profiles/auth-secrets` returns the auth secret name patterns this
  installation allows and the names already in use. The profile editor shows them under
  the auth secret field and suggests them while you type.
