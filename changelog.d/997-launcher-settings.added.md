- The Helm chart can configure the launcher: `launcher.extraEnv` sets its variables, such as
  `RUST_LOG` or `ORBIT_LAUNCHER_JOB_DEADLINE_SECONDS`. `extraEnv` still reaches only the API
  and the fixed workers.
