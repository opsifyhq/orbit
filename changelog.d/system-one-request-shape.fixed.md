- Auto mode's native System One adapter now sends the protocol's real request shape:
  `state` as a single text string for one input and choice options under
  `questions.<name>.criteria`, and reports bounded provider error bodies on non-2xx
  responses (helping diagnose 400s).
