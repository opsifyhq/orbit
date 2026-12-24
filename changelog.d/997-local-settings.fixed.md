- A native API or worker (`cargo run`, `make worker-opencode`) reads all of `.env`. An
  unquoted space in `.env.example` made it stop at that line without a message, so the
  worker did not find its token and the API did not see your own `ORBIT_MASTER_KEY` (#997).
  **Upgrade:** your own `.env` still has the old line. Write
  `ORBIT_DEV_USER_NAME="ORBIT Developer"`, and remove the lines `ORBIT_DATABASE_URL`,
  `ORBIT_NATS_URL` and `ORBIT_EVENTS_DRIVER`: they fit the containers only, and Compose
  sets them itself. Credentials that a native API stored before were encrypted with its
  built-in development key. To keep reading them, remove the `ORBIT_MASTER_KEY` line too.
  If it holds the example key, Compose is not affected, because that is its default. A key
  of your own must stay for Compose.
- Compose passes the settings of `.env` for sign-in (`ORBIT_OIDC_*`,
  `ORBIT_ALLOW_API_TOKENS`), the development user (`ORBIT_DEV_USER_*`) and the database
  pool (`ORBIT_DB_*`) to the API, so single sign-on can be set up there. The web app takes
  `ORBIT_WEB_DEV_TOKEN` and uses `ORBIT_DEV_TOKEN` only when that is not set (#997).
  **Upgrade:** check these lines in your `.env`, because Compose ignored them before. If
  you changed `ORBIT_DEV_TOKEN`, remove the line `ORBIT_WEB_DEV_TOKEN` or give it the same
  value.
- In the Compose stack an OpenCode worker without `ORBIT_OPENCODE_AUTH_HOST_PATH` starts
  without a sign-in file. The launcher asked Docker for a path that exists only inside its
  own container, which Docker Desktop refuses. The quick start and `make compose-up` no
  longer create an empty `.orbit-auth-export.json` (#997).
