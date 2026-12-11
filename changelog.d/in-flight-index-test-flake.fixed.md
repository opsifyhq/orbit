- Two store tests that assert index use no longer fail at random on `main`. The in-flight
  metrics test checks the index definition and the query predicate instead of the plan
  PostgreSQL happened to choose. The team loop test links its history to runs, as
  production does, and accepts either running-only index (#447).
