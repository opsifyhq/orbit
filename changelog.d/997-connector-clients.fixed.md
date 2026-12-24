- Kubernetes `pods.logs` returns the newest lines of a log that is larger than
  `maxLogBytes`; it returned the oldest of the requested lines. A pod inventory of exactly
  500 containers no longer fails: it is stored as an incomplete inventory (#997).
