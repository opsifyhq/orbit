- The chart's ingress lets a request of up to 4 MB through, so ORBIT's own limit of 2 MiB
  counts. ingress-nginx stopped at 1 MiB, for example for a large skill (#997).
  **Upgrade:** set `nginx.ingress.kubernetes.io/proxy-body-size` in `ingress.annotations`
  if you raised `platform.bodyLimitBytes` above 4 MB.
- The chart's values and network notes say that `networkPolicy.worker.egressExcept` must
  be changed together with narrower `egressCidrs`. Kubernetes refuses the policy
  otherwise (#997).
