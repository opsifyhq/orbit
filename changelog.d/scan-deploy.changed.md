- The deployment helpers no longer default to one maintainer cluster.
  `scripts/build-images.sh`, `scripts/push-images.sh` and `make images`/`push` need
  `REGISTRY`, and their `TAG` defaults to the chart `appVersion` instead of `0.1.0`.
  `scripts/deploy.sh` and `make deploy` need `KUBE_CONTEXT`, plus `REGISTRY` and
  `INGRESS_HOST` with the default `values.yaml`; they stop before contacting the cluster
  when one is missing. **Upgrade:** set these variables explicitly where you relied on the
  old defaults.
- `scripts/deploy.sh` takes `INGRESS_SCHEME` (`http` or `https`, default `http`) for the
  CORS origin and public base URL it derives from `INGRESS_HOST`, reads the release Secret
  under the chart's name for any `RELEASE` (`SECRET_NAME` overrides it) and sets
  `launcher.tools.tag` with the other image tags.
