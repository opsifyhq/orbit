- The Helm chart can configure the launcher: `launcher.extraEnv` sets its variables, such as
  `RUST_LOG` or `ORBIT_LAUNCHER_JOB_DEADLINE_SECONDS`, and `platform.logFormat` now holds for
  the launcher and the Kubernetes workers it starts. **Upgrade:** with the default
  `platform.logFormat=json` their logs change from text to JSON. `extraEnv` still reaches
  only the API and the fixed workers (#997).
