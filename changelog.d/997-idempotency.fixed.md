- Starting a team run with an idempotency key longer than 200 bytes is refused with 422, as
  for an agent. Before, the key was dropped, so a retry started a second run. An A2A
  message id that is too long is refused by its own name (#997).
