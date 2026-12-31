#!/usr/bin/env bash
# Run only against the PostgreSQL container created here.
set -euo pipefail
set +x
cd "$(dirname "$0")/.."
unset ORBIT_TEST_DATABASE_URL
image=${POSTGRES_TEST_IMAGE:-postgres:17-alpine}
POSTGRES_PASSWORD="$(openssl rand -hex 24)"
export POSTGRES_PASSWORD
container="$(docker run --detach -e POSTGRES_PASSWORD -p 127.0.0.1::5432 "$image")"
trap 'docker rm --force --volumes "$container" >/dev/null' EXIT

connect() {
    local port
    port="$(docker port "$container" 5432/tcp | cut -d: -f2)"
    export ORBIT_TEST_DATABASE_URL="postgres://postgres:$POSTGRES_PASSWORD@127.0.0.1:$port/postgres"
    for _ in {1..60}; do
        if docker exec "$container" pg_isready -h 127.0.0.1 -U postgres >/dev/null; then
            return
        fi
        sleep 1
    done
    echo "Temporary database did not start" >&2
    exit 1
}

sql() {
    docker exec "$container" psql -U postgres -At -v ON_ERROR_STOP=1 -c "$1"
}

connect
suite=(cargo test --locked -p orbit-api --test api_integration)
if [[ "${1:-}" == --worker-loss ]]; then
    "${suite[@]}" -- --ignored --exact work_runs::seed_interrupted_read | grep -F '1 passed'
    org="$(sql "SELECT org_id FROM approvals WHERE status='pending'")"
    [[ -n "$org" ]]
    docker stop "$container" >/dev/null
    sleep 95
    docker start "$container" >/dev/null
    connect
    ORBIT_TEST_RESTART_ORG="$org" "${suite[@]}" -- --ignored --exact work_runs::recover_interrupted_read | grep -F '1 passed'
    exit 0
fi
"${suite[@]}" -- --exact \
    work_runs::a_report_runs_once_and_completes_only_when_its_output_was_delivered \
    work_runs::a_teams_report_runs_through_its_steps_and_completes_when_its_output_was_delivered
"${suite[@]}" -- --exact responsibilities::a_bound_deployment_opens_one_investigation_across_takeover | grep -F '1 passed'
fingerprint="SELECT string_agg(row_to_json(d)::text, ',' ORDER BY work_id, attempt_seq) FROM work_decisions d"
before="$(sql "$fingerprint" | openssl dgst -sha256)"
[[ "$(sql 'SELECT count(*) FROM work_decisions')" -ge 2 ]]
started="$(sql 'SELECT pg_postmaster_start_time()')"
docker restart "$container" >/dev/null
connect
[[ "$(sql 'SELECT pg_postmaster_start_time()')" != "$started" ]]
[[ "$(sql "$fingerprint" | openssl dgst -sha256)" == "$before" ]]
cargo test --locked -p orbit-store --test decision_replay -- --ignored --nocapture | grep -F "1 passed"
[[ "$(sql "$fingerprint" | openssl dgst -sha256)" == "$before" ]]
