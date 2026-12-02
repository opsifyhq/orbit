- Execution detail asks for at most 500 events (the API's documented page limit) instead of
  1000, which returned 400 and left the live stream without a resume cursor. Finished runs
  no longer open a live stream at all.
