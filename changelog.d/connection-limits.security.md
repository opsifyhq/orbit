- A limit typed in Connection Studio is always stored, or Save stops and names the field.
  **Allowed repositories** (GitHub), **Allowed folders** and **Allowed recipients**
  (Exchange) and **Allowed buckets** (S3) accepted only a JSON list. Text such as
  `owner/repo` was dropped as soon as another field changed: a new GitHub connection was
  saved without a limit, and an edited one kept its older, wider list. Entries are now
  separated by commas, and a JSON list still works. On Kubernetes, a change to
  `namespaces` in **Advanced** is no longer undone by Save. The API refuses an `allowed*`
  limit that is not a list of entries, and a GitHub entry that is not `owner/repo`; it used
  to store them, and text in place of a list was no limit at all. The connection page says
  when a GitHub or GitLab connection has no limit. **Upgrade:** open each GitHub connection
  and check **Allowed repositories**; existing connections are not changed.
