- The API pods stay in service while NATS is down. The readiness probe waited for NATS
  longer than Kubernetes waits for the probe, so all pods were taken out of the Service
  after half a minute (#997).
- The API starts while NATS is down and connects when it is back (#997). **Upgrade:** a
  wrong NATS address or credential no longer stops the start. Look for `eventBus` in the
  answer of `/readyz`, or for "could not connect to NATS" in the log.
