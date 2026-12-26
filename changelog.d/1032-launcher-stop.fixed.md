- A stop that waits for Kubernetes pods no longer holds one of the launcher's `kubectl`
  slots, so other launches and status reads go on. A stop also deletes the Secret with the
  worker's environment when Kubernetes would not.
