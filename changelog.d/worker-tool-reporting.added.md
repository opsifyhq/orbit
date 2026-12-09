- Workers report the command-line tools they find on their `PATH` (`git`, `curl`, `gh`,
  `glab`, `rg`, `jq`, `yq`, `nc`, `kubectl`, `helm`, `tofu`, `python3`, `node`) and their
  versions on every heartbeat, and **Live workers** lists them. The report is
  informational; claims do not depend on it yet. The OpenCode and Pi worker images now
  include `jq`, `nc` (OpenBSD netcat) and `rg` (ripgrep). Design:
  [ADR 0018](docs/decisions/0018-worker-tool-palette.md).
