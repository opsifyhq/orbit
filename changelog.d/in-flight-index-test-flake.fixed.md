- Two store tests that assert index use no longer fail at random on `main`. The in-flight
  metrics test checks the index definition and the query predicate instead of the plan
  PostgreSQL happened to choose, and the team loop test seeds history the way production
  stores it, so only one index fits (#447).
