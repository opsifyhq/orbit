# GitLab version 2 run input

A run input as ORBIT stores it for a GitLab queue item with a completion policy
(ADR 0020, #695): the binding, the item's key and the policy in the definition
snapshot. It was written by `DeliveryBinding::freeze` from invented values, and
`tests/work_contract.rs` reads it back with `RunContract::of_run`, which checks
the binding against everything else in the file.
