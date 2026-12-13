#!/usr/bin/env bash
# #708: run the real Pi from a worker image on a Docker network with no route out, the way
# the ORBIT adapter starts it for a platform provider, and record what it asks for.
#
#   IMAGE=orbit-worker-pi:<tag> OUT=/some/empty/dir scripts/review/offline-pi/run.sh
#
# Only containers this script names are created, on a network of its own, and all are
# removed at the end. Nothing is pulled: IMAGE must already be local. The recorder runs
# from the same image (it needs only Node).
set -euo pipefail
IMAGE=${IMAGE:?set IMAGE to a local orbit-worker-pi image}
OUT=${OUT:?set OUT to an empty directory for the records}
HERE=$(cd "$(dirname "$0")" && pwd)
NET=orbit708-offline
SUBNET=10.231.208.0/24
REC_IP=10.231.208.2
REC=orbit708-recorder
WORK=
cleanup() { docker rm -f "$REC" >/dev/null 2>&1 || true; docker network rm "$NET" >/dev/null 2>&1 || true; [ -n "$WORK" ] && rm -rf "$WORK"; true; }
trap cleanup EXIT
cleanup
WORK=$(mktemp -d)
cp "$HERE/recorder.cjs" "$WORK/"
# The same models.json the adapter writes for a platform provider (write_platform_models).
cat > "$WORK/models.json" <<'JSON'
{
  "$schema": "https://pi.dev/schemas/models.schema.json",
  "providers": {
    "orbit-platform": {
      "name": "ORBIT platform provider",
      "baseUrl": "http://llm.site.example:8080/v1",
      "api": "openai-completions",
      "apiKey": "$OPENAI_API_KEY",
      "models": [{ "id": "scripted-1", "name": "scripted-1", "contextWindow": 32768, "maxTokens": 4096 }]
    }
  }
}
JSON
docker network create --internal --subnet "$SUBNET" "$NET" >/dev/null

recorder() { # MODEL=on|off
  docker rm -f "$REC" >/dev/null 2>&1 || true
  docker run -d --name "$REC" --network "$NET" --ip "$REC_IP" --user 0 --read-only \
    -e SELF_IP="$REC_IP" -e MODEL="$1" -v "$WORK:/rec:ro" --entrypoint node "$IMAGE" /rec/recorder.cjs >/dev/null
  for _ in $(seq 1 50); do docker logs "$REC" 2>/dev/null | grep -q '"kind":"ready"' && return; perl -e 'select(undef,undef,undef,0.2)'; done
  echo "recorder did not start" >&2; exit 1
}

# A worker-like container: non-root (the image's user), read-only root, empty tmpfs
# caches, DNS only from the recorder.
worker() { # name, extra docker args..., -- command
  local name=$1; shift
  local args=()
  while [ "$1" != "--" ]; do args+=("$1"); shift; done
  shift
  set +e
  perl -e 'alarm 120; exec @ARGV' docker run --rm --network "$NET" --dns "$REC_IP" --read-only \
    --tmpfs /tmp:exec --tmpfs /home/orbit:uid=10001,gid=10001 -e HOME=/home/orbit \
    -v "$WORK:/rec:ro" ${args[@]+"${args[@]}"} --entrypoint sh "$IMAGE" -c "$*" \
    > "$OUT/$name.stdout" 2> "$OUT/$name.stderr"
  echo $? > "$OUT/$name.exit"
  set -e
  docker logs "$REC" > "$OUT/$name.record.jsonl" 2>&1
}

PI='mkdir -p /tmp/agent /tmp/ws /tmp/sessions && cp /rec/models.json /tmp/agent/ && cd /tmp/ws && echo hello > note.txt && pi --print --mode json --approve --no-context-files --session-dir /tmp/sessions --append-system-prompt "Answer tersely." --provider orbit-platform --model scripted-1 --thinking low --tools read,grep,find,ls,codemode "List the workspace, then reply with the marker."'
KEY=(-e OPENAI_API_KEY=test-only-not-a-secret -e OPENAI_BASE_URL=http://llm.site.example:8080/v1 -e PI_CODING_AGENT_DIR=/tmp/agent)
# The switches the adapter sets (PI_OFFLINE_ENV in crates/orbit-harness/src/pi.rs).
OFFLINE=(-e PI_OFFLINE=1 -e PI_SKIP_VERSION_CHECK=1 -e PI_TELEMETRY=0)

docker image inspect "$IMAGE" --format '{"image":"{{.Id}}","created":"{{.Created}}","arch":"{{.Architecture}}","user":"{{.Config.User}}"}' > "$OUT/image.json"
docker run --rm --network none --entrypoint pi "$IMAGE" --version > "$OUT/pi-version.txt" 2>&1 || true

# Control: the record must show a lookup of a reserved name and a connection to a public
# name, both failing for the process, or it cannot be trusted to show anything.
recorder on
worker control -- 'node -e "require(\"dns\").lookup(\"blocked.invalid\",(e,a)=>console.log(\"lookup\",e?e.code:a)); fetch(\"https://example.com/\").then(r=>console.log(\"fetch\",r.status)).catch(e=>console.log(\"fetch failed\",e.cause?e.cause.code:e.message))"'

# 1. Tool use with streaming, offline switches as the adapter sets them.
recorder on
worker offline "${KEY[@]}" "${OFFLINE[@]}" -- "$PI"
# 2. The same run again from empty caches (a restarted pod).
recorder on
worker restart "${KEY[@]}" "${OFFLINE[@]}" -- "$PI"
# 3. The endpoint answers 503: the run must fail clearly, same host, same model.
recorder off
worker outage "${KEY[@]}" "${OFFLINE[@]}" -- "$PI"
# 4. No credential.
recorder on
worker no-credential -e OPENAI_BASE_URL=http://llm.site.example:8080/v1 -e PI_CODING_AGENT_DIR=/tmp/agent "${OFFLINE[@]}" -- "$PI"
# 5. Without the offline switches, to show what they prevent.
recorder on
worker online "${KEY[@]}" -- "$PI"

# One redacted record for review: what each case asked for and how it ended. It holds the
# placeholder names, this script's own addresses and the scripted model's marker only.
for name in control offline restart outage no-credential online; do
  printf '%-14s exit %s\n' "$name" "$(cat "$OUT/$name.exit")"
  node -e '
    const fs = require("fs"); const [dir, name] = process.argv.slice(1);
    const events = fs.readFileSync(`${dir}/${name}.record.jsonl`, "utf8").split("\n").filter(Boolean).map(JSON.parse)
      .filter((e) => e.kind !== "ready").map(({ at, ...rest }) => rest);
    const out = fs.readFileSync(`${dir}/${name}.stdout`, "utf8");
    const err = fs.readFileSync(`${dir}/${name}.stderr`, "utf8");
    const ended = /"stopReason":"(\w+)"/g; let stop; for (const m of out.matchAll(ended)) stop = m[1];
    const line = { case: name, exit: Number(fs.readFileSync(`${dir}/${name}.exit`, "utf8")), lastStopReason: stop ?? null,
      answered: out.includes("PI_OFFLINE_OK"), stderrFirstLine: err.split("\n").find(Boolean) ?? null, events };
    if (name === "control") line.stdout = out.trim().split("\n");
    console.log(JSON.stringify(line));
  ' "$OUT" "$name" >> "$OUT/record.jsonl"
done
