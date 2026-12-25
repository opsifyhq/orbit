- The launcher's admission policies now allow a worker pod only `emptyDir` and allowed
  Secret volumes, require the labels of a launched worker, and always refuse the metrics
  token and ingress TLS Secrets.
  **Upgrade:** when your platform team installs the policies
  (`launcher.admissionPolicy.preinstalled=true`), let them apply the policies of this
  version first. The launcher checks the new rules before it starts and does not start
  without them.
