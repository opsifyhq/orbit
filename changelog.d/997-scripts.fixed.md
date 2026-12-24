- `scripts/deploy.sh` works with an operator-managed Secret that holds a fixed-worker
  token. It reuses tokens only from the Secret that the same Helm release made, and no
  longer passes them on beside `secrets.create: false`, which the chart refuses (#997).
- `scripts/smoke-worker-termination.sh` no longer stops at the check of the launch,
  `scripts/dump-openapi.sh out.json` writes the file where you called it, and the Node
  scripts work in a checkout whose path has a space (#997).
- The weekly package clean-up fails when a request to GitHub fails. It still cleans the
  other packages, and deletes nothing when it cannot read which releases to keep (#997).
- The weekly dependency check also watches the Docker CLI and kubectl of the launcher image, and
  `versions.json` holds their pins. It still reports the others when the Rust release list
  cannot be read (#997).
