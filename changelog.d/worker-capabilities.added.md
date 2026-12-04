- Workers report their build version and broker connectors on heartbeat and claim. The API
  only gives a run to a worker that supports every connector bound by the agent, so an old
  worker cannot claim an Exchange run without Exchange tools.
- The Workers page shows version, connector support and the owning token/profile, marks
  legacy, outdated and unmanaged workers, and can revoke a worker token.
- Execution details show the worker version that ran the execution.
