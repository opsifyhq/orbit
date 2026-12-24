- `scripts/deploy.sh` works with an operator-managed Secret that holds a fixed-worker
  token. It reuses tokens only from the Secret that the same Helm release made, and no
  longer passes them on beside `secrets.create: false`, which the chart refuses (#997).
