- Starting a team run with an idempotency key longer than 200 bytes is refused with 422, as
  for an agent. Before, the key was dropped, so a retry started a second run. An A2A
  message id that is too long is refused by its own name (#997).
- **Run again** pressed a second time after a lost connection opens the run the first press
  started, instead of starting another. The page no longer says that nothing was started
  when ORBIT gave no answer. Over the API, both rerun routes take an `Idempotency-Key`
  header (#997).
