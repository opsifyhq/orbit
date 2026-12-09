- An opt-in OrbStack test environment for macOS, each piece with one `make` command:
  OpenCode and Pi workers in containers (`make harnesses-up`), a fake GitHub, GitLab,
  Telegram, X and webhook service (`make fakes-up`), and ORBIT on OrbStack's built-in
  Kubernetes using local images (`make k8s-up`). See
  [the OrbStack guide](docs/development/orbstack.md).
- The OpenCode and Pi worker images build natively on arm64. The OpenCode, `gh` and
  `glab` binaries are now checksum-pinned for both amd64 and arm64.
