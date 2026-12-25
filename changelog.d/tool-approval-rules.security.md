- The approval rules ORBIT suggests for `kubectl`, `helm` and `tofu` also match when another
  command, `sudo` or a variable comes first (`cd deploy && kubectl delete ...`), and the
  `kubectl` rule now covers `run`, `exec`, `label`, `annotate`, `taint`, `set`, `cp`,
  `expose`, `autoscale` and `uncordon`. **Upgrade:** rules you saved earlier keep the old
  pattern. Open the worker setup, add the rule it suggests, and delete the old one.
