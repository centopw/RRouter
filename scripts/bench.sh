#!/usr/bin/env bash
# Run the §6.4 baseline end to end against a release build with a temp data dir.
#
#   scripts/bench.sh                          # 30k chat + 10k stream at c=32, plus c=256
#   BENCH_REQUESTS=2000 BENCH_STREAM_REQUESTS=500 ./scripts/bench.sh   # smoke
#
# Every run writes its JSON document under $BENCH_OUT (default: mktemp -d).
# The gateway runs with accounting on, an API key on the request path and a
# seeded openai connection whose base_url_override points at `bench mock`, so
# the only difference between the direct and gateway runs is the gateway.
set -euo pipefail
cd "$(dirname "$0")/.."

REQUESTS=${BENCH_REQUESTS:-30000}
STREAM_REQUESTS=${BENCH_STREAM_REQUESTS:-10000}
CONCURRENCY=${BENCH_CONCURRENCY:-32}
SCALE_CONCURRENCY=${BENCH_SCALE_CONCURRENCY:-256}
REPEATS=${BENCH_REPEATS:-1}
MODEL=${BENCH_MODEL:-gpt-4.1}
UP=${BENCH_UP_PORT:-20129}
GW=${BENCH_GW_PORT:-20128}
OUT=${BENCH_OUT:-$(mktemp -d "${TMPDIR:-/tmp}/rrouter-bench.XXXXXX")}
DATA=${BENCH_DATA:-$(mktemp -d "${TMPDIR:-/tmp}/rrouter-bench-data.XXXXXX")}
BENCH=${BENCH_BIN:-target/release/bench}
RR=${RR:-target/release/rrouter}
MOCK_PID=
GW_PID=

cleanup() {
  [ -n "$GW_PID" ] && kill "$GW_PID" 2>/dev/null || true
  [ -n "$MOCK_PID" ] && kill "$MOCK_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  [ "${BENCH_KEEP:-0}" = "1" ] || rm -rf "$DATA"
}
trap cleanup EXIT

say() { printf 'bench: %s\n' "$*"; }
fail() { printf 'bench: FAIL %s\n' "$*" >&2; exit 1; }

wait_port() {
  local port=$1 what=$2 tries=${3:-200}
  for _ in $(seq 1 "$tries"); do
    python3 -c "import socket,sys;s=socket.socket();sys.exit(s.connect_ex(('127.0.0.1',$port)))" \
      && return 0
    sleep 0.05
  done
  fail "$what did not open port $port"
}

wait_health() {
  local port=$1 tries=${2:-200}
  for _ in $(seq 1 "$tries"); do
    python3 - "$port" <<'PY' && return 0
import sys, urllib.request
try:
    with urllib.request.urlopen(f"http://127.0.0.1:{sys.argv[1]}/health", timeout=2) as r:
        sys.exit(0 if r.status == 200 else 1)
except Exception:
    sys.exit(1)
PY
    sleep 0.05
  done
  fail "gateway /health never returned 200"
}

pick_median() {
  local pattern=$1 target=$2
  python3 - "$pattern" "$target" <<'PY'
import glob, json, shutil, sys
files = sorted(glob.glob(sys.argv[1]))
if not files:
    sys.exit(f"bench: no files for {sys.argv[1]}")
ranked = sorted(files, key=lambda f: json.load(open(f))["latency_us"]["p99"])
chosen = ranked[len(ranked) // 2]
shutil.copyfile(chosen, sys.argv[2])
print(f"bench: median run {chosen} -> {sys.argv[2]} (of {len(files)})")
PY
}

command -v python3 >/dev/null || fail "python3 is required"
[ -f Cargo.toml ] || fail "run from the repo root"
mkdir -p "$OUT"

say "building release binaries"
cargo build --release --bin bench --bin rrouter
[ -x "$BENCH" ] && [ -x "$RR" ] || fail "release binaries missing"

say "mock upstream on 127.0.0.1:$UP"
"$BENCH" mock --port "$UP" --model "$MODEL" >"$OUT/mock.log" 2>&1 &
MOCK_PID=$!
wait_port "$UP" "mock"

say "gateway on 127.0.0.1:$GW with data dir $DATA"
RROUTER_PORT=$GW \
RROUTER_DATA_DIR=$DATA \
RROUTER_REQUIRE_API_KEY=true \
RROUTER_REQUEST_TIMEOUT_SECS=60 \
RROUTER_ACCESS_LOG=false \
"$RR" >"$OUT/gateway.log" 2>&1 &
GW_PID=$!
wait_health "$GW"

API_KEY=$(python3 - "$GW" "$UP" <<'PY'
import json, sys, urllib.request
gw, up = int(sys.argv[1]), int(sys.argv[2])

def post(path, body):
    req = urllib.request.Request(
        f"http://127.0.0.1:{gw}{path}",
        data=json.dumps(body).encode(),
        headers={"content-type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=10) as r:
        return json.loads(r.read())

post("/api/connections", {
    "provider": "openai",
    "auth_type": "api_key",
    "name": "bench",
    "credentials": {
        "api_key": "bench-upstream-key",
        "base_url_override": f"http://127.0.0.1:{up}/v1/chat/completions",
    },
})
key = post("/api/keys", {"name": "bench"})["key"]
print(key)
PY
)
[ -n "$API_KEY" ] || fail "key seeding failed"
say "seeded key and connection"

printf -v DIRECT 'http://127.0.0.1:%s' "$UP"
printf -v VIA 'http://127.0.0.1:%s' "$GW"

for pair in "chat:$REQUESTS" "stream:$STREAM_REQUESTS"; do
  profile=${pair%%:*}
  requests=${pair##*:}
  say "profile $profile: direct c=$CONCURRENCY n=$requests"
  "$BENCH" run --url "$DIRECT" --profile "$profile" --model "$MODEL" \
    --concurrency "$CONCURRENCY" --requests "$requests" --json >"$OUT/direct-$profile.json"
  for repeat in $(seq 1 "$REPEATS"); do
    say "profile $profile: gateway c=$CONCURRENCY n=$requests run $repeat/$REPEATS"
    "$BENCH" run --url "$VIA" --profile "$profile" --model "$MODEL" --api-key "$API_KEY" \
      --concurrency "$CONCURRENCY" --requests "$requests" --pid "$GW_PID" --json \
      >"$OUT/gateway-$profile-r$repeat.json"
  done
  pick_median "$OUT/gateway-$profile-r*.json" "$OUT/gateway-$profile.json"
done

say "profile chat: c=$SCALE_CONCURRENCY scaling run"
"$BENCH" run --url "$VIA" --profile chat --model "$MODEL" --api-key "$API_KEY" \
  --concurrency "$SCALE_CONCURRENCY" --requests "$REQUESTS" --pid "$GW_PID" --json \
  >"$OUT/gateway-chat-scale.json"

echo
echo "== §6.2 added latency (direct vs gateway) =="
"$BENCH" compare "$OUT/direct-chat.json" "$OUT/gateway-chat.json"
echo
echo "== §6.2 added TTFB (direct vs gateway streams) =="
"$BENCH" compare "$OUT/direct-stream.json" "$OUT/gateway-stream.json"
echo
echo "== §6.2 concurrency scaling (c=$CONCURRENCY vs c=$SCALE_CONCURRENCY) =="
"$BENCH" compare "$OUT/gateway-chat.json" "$OUT/gateway-chat-scale.json"

python3 - "$OUT" <<'PY'
import json, os, sys
out = sys.argv[1]
chat = json.load(open(os.path.join(out, "gateway-chat.json")))
stream = json.load(open(os.path.join(out, "gateway-stream.json")))
scale = json.load(open(os.path.join(out, "gateway-chat-scale.json")))
rss = chat.get("rss_kb") or {}
print()
print("== §6.2 gate ==")
print(f"throughput chat    {chat['throughput_rps']:>10}/s   target >= 3000 at p99 <= 25 ms, zero errors")
print(f"throughput stream  {stream['throughput_rps']:>10}/s   target >= 1000 streams/s, zero errors")
print(f"p99 chat / stream  {chat['latency_us']['p99']:>10} / {stream['latency_us']['p99']} us")
print(f"errors chat/stream {chat['errors']['total']:>10} / {stream['errors']['total']}")
if rss:
    print(f"rss kb max         {rss.get('max'):>10}   target <= 120 MiB idle")
print(f"c={scale['concurrency']} p99        {scale['latency_us']['p99']:>10} us")
print(f"artifacts          {out}")
PY
say "done"
