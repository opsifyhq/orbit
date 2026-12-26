# Back up, upgrade and restore

What an administrator must keep safe, and the order of an upgrade and of a restore. The
chart's own runbooks go deeper; this page names them where they apply.

## What holds the state

| What | Why it matters | Where it is |
| --- | --- | --- |
| The PostgreSQL database | Everything ORBIT stores: agents, runs and their events, approvals, connections, stored artifacts, the audit log | `ORBIT_DATABASE_URL`; the bundled database of the chart or of Compose, or your own |
| The master key | It decrypts the credentials in the database. Without the same key a restored database cannot use any stored credential | `ORBIT_MASTER_KEY`; `master-key` in the chart's Secret |
| Your configuration | To bring the same installation back | Your Helm values or `.env`, and Secrets you created yourself (OIDC client secret, license, private CA) |

NATS holds no state you need to back up. The event bus only speeds things up; ORBIT
reads everything it needs from PostgreSQL. Worker workspaces are scratch space.

The master key cannot be rotated yet
([ADR 0004](../decisions/0004-secrets.md)). Keep a copy outside the cluster, apart from
the database backup: someone who holds both can read every stored credential.

## Back up

1. Dump the database with PostgreSQL's own tool, from a machine that can reach it:

   ```bash
   pg_dump --format=custom --file=orbit.dump "$ORBIT_DATABASE_URL"
   ```

   On the local Compose stack:

   ```bash
   docker compose --env-file .env -f deploy/compose/compose.yaml exec -T db pg_dump -U orbit --format=custom orbit > orbit.dump
   ```

2. Store the master key and your configuration with the same date, in a different place.
3. Restore the dump into an empty test database now and then. A backup that was never
   restored is not known to work.

A managed PostgreSQL service usually takes backups itself. You still need the master key
and your configuration.

## Upgrade

Migrations only go forward. The API applies them when it starts
(`ORBIT_DB_AUTO_MIGRATE`, on by default), under a lock, so several replicas are safe. A
Helm rollback puts the old programs back, not the old database, so the way back from a
failed upgrade is a restore.

1. Read the release notes in `CHANGELOG.md` for settings that were renamed or removed.
2. Take a backup, as above.
3. Let running work finish, or accept that it fails. A fixed worker interrupts its runs
   8 seconds after it is told to stop; see
   [Terminating polling workers](kubernetes-launcher.md#terminating-polling-workers) to
   give them longer.
4. Upgrade the API, the web app, the launcher and the workers to the same version:
   `helm upgrade` with your values, or new images and `docker compose up -d`. ORBIT
   replaces the workers of a worker setup without its own image tag, after their runs have
   finished. Change the tag of the other setups and choose **Relaunch**.
5. Check `/readyz`, sign in, and start one small run. Nothing holds scheduled work back
   meanwhile: schedules, work sources and notifications go on as soon as the API runs.

No order between the parts has been tested, so do not leave them on different versions for
long. What is known to go wrong in between:

- An older worker writes to a code host without the records that a newer API uses to recover
  a queue item. It is also refused work under a completion policy when the newer version
  tests more; those runs stay queued until the worker is replaced.
- An older launcher cannot confirm that a polling worker stopped
  ([Stopping a polling launch](kubernetes-launcher.md#stopping-a-polling-launch)).
- The [Deployment observer](../guide/kubernetes-connector.md#observe-one-deployment) needs
  an API and a worker of the same version.

`deploy/helm/orbit/UPGRADES.md` covers a restricted namespace, values to review and what
to do when a migration fails.

## Restore

**Nothing in ORBIT holds outside work back.** Within seconds after the API starts on the
restored data it claims every enabled schedule that became due since the backup, claims new
issues of enabled work sources, which writes labels to the code host, and sends the
notifications that waited in the backup. Scaling the workers to zero does not stop this, and
there is no setting for it. So restore where the API cannot reach your code hosts and
notification targets, and keep that block until step 5 is done.

1. Start from an empty database and the same ORBIT version that made the backup, or a
   newer one. Installing the chart starts the API, and the API creates the tables and the
   first rows. So with the chart the database is no longer empty after the install, and the
   command in step 3 was only run on an empty one. [What was rehearsed](#what-was-rehearsed)
   describes how the restore drill gets around this.
2. Block outside traffic as described above. Keep the workers off too: scale them to zero,
   or do not start them.
3. Load the dump:

   ```bash
   pg_restore --no-owner --dbname="$ORBIT_DATABASE_URL" orbit.dump
   ```

4. Start the API with the **same master key**. Open a connection that the API can
   still reach and choose **Test**: when it passes, the key fits the data. A connection
   behind the block can only be tested after the block is gone.
5. Look at the schedules and work sources that are on, and turn off what must not go on yet.
   Look at runs that were queued or running at the time of the backup before you start
   the workers. Work that wrote to GitHub, GitLab or a cluster after the backup is not in
   the restored database; ORBIT does not know about it.

`deploy/helm/orbit/RECOVERY.md` covers what an uninstall removes, who owns which
objects, and a restore into a separate namespace.

## What was rehearsed

The chart has scripted drills for an upgrade and a restore (`scripts/helm/upgrade.py`,
`scripts/helm/restore.py`). The upgrade drill is written for 0.42.0 to 0.43.0 and
refuses a newer version. No drill has run on a disconnected site.

The restore drill works only on data it makes itself; it accepts no dump or release of
yours. It stops the worker and the API, dumps the database, and installs the same release
name in a second namespace. There it stops the API again, checks the master key, the dump
and the list of migrations, and loads the dump into a new database with
`--exit-on-error --single-transaction`, so a database that loaded only in part cannot pass
for a good one. It then gives that database the name the API uses, starts the API, checks
that a wrong master key fails, and runs one task.

The dump and
restore commands on this page ran once against a local test database, and the restored
database had the same tables and rows. Starting ORBIT on a restored database and an
upgrade between two releases were not tried for this page.
