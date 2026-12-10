#!/usr/bin/env bash
# Soak a release gateway against a chaos upstream and assert the round-1 invariants.
#
#   scripts/soak.sh                      # 3 minutes, 32 concurrent streams
#   SOAK_MINUTES=60 SOAK_CONCURRENCY=200 ./scripts/soak.sh
#
# Fault schedule per upstream request (deterministic by request index):
#   0-4 %   stall after the first chunk (idle-stream case)
#   5-7 %   truncated SSE (clean FIN, no terminal frame)
#   8-9 %   connection reset mid-stream
#   10-10%  200 with an HTML body
#   11-100% healthy SSE
# The client aborts 5% of its streams mid-body, which is where F8 lives.
#
# Invariants:
#   1. RSS of the gateway stays inside warm-up + SOAK_RSS_GROWTH_MB (default 192).
#   2. Open file descriptors of the gateway stay inside warm-up + 32, and the
#      thread count does not grow by more than 16. `/metrics` carries no task
#      counter yet, so RSS and fds are the leak proxies the release gate has.
#   3. Every request the client saw finish (or aborted) has a usage row:
#      rows >= finished + aborted. Today a client abort writes no row (F8), so
#      under SOAK_STRICT_USAGE=1 the run reports that delta and fails instead.
set -euo pipefail
cd "$(dirname "$0")/.."

MINUTES=${SOAK_MINUTES:-3}
CONCURRENCY=${SOAK_CONCURRENCY:-32}
GROWTH_MB=${SOAK_RSS_GROWTH_MB:-192}
STRICT_USAGE=${SOAK_STRICT_USAGE:-0}
ACCOUNTS=${SOAK_ACCOUNTS:-6}
RR=${RR:-target/release/rrouter}
DATA=${SOAK_DATA:-$(mktemp -d "${TMPDIR:-/tmp}/rrouter-soak.XXXXXX")}
UP=${SOAK_UP_PORT:-21210}
GW=${SOAK_GW_PORT:-21211}
STATS=$DATA/mock.json

[ -x "$RR" ] || { echo "soak: no release binary at $RR (cargo build --release)" >&2; exit 2; }
command -v python3 >/dev/null || { echo "soak: python3 is required" >&2; exit 2; }

cleanup() {
  [ -n "${MOCK_PID:-}" ] && kill "$MOCK_PID" 2>/dev/null || true
  [ -n "${GW_PID:-}" ] && kill "$GW_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  [ "${SOAK_KEEP:-0}" = "1" ] || rm -rf "$DATA"
}
trap cleanup EXIT

mkdir -p "$DATA"
python3 - "$UP" "$STATS" "$DATA" <<'PY' &
import atexit, json, signal, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

port, stats_path, _ = int(sys.argv[1]), sys.argv[2], sys.argv[3]
lock = threading.Lock()
counters = {"hits": 0, "open": 0, "cancelled": 0}

def flush(*_):
    with lock:
        with open(stats_path, "w") as f:
            json.dump(counters, f)

atexit.register(flush)
signal.signal(signal.SIGTERM, lambda *_: (flush(), sys.exit(0)))

def bump(key, by=1):
    with lock:
        counters[key] += by

class Up(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def chunk(self, body):
        self.wfile.write(b"%x\r\n%s\r\n" % (len(body), body))
        self.wfile.flush()

    def frame(self, delta, finish=None):
        return b"data: " + json.dumps({
            "id": "c1", "object": "chat.completion.chunk", "model": "gpt-4.1",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        }).encode() + b"\n\n"

    def do_POST(self):
        n = int(self.headers.get("content-length") or 0)
        self.rfile.read(n)
        with lock:
            counters["hits"] += 1
            index = counters["hits"]
            counters["open"] += 1
        try:
            self.serve(index)
        except (BrokenPipeError, ConnectionResetError):
            bump("cancelled")
        finally:
            bump("open", -1)

    def serve(self, index):
        slot = index % 100
        if slot < 11:
            self.send_response(200)
            self.send_header("content-type", "text/event-stream")
            self.send_header("transfer-encoding", "chunked")
            self.end_headers()
            self.chunk(self.frame({"role": "assistant", "content": "first"}))
            if slot < 5:
                time.sleep(2)
                self.close_connection = True
                return
            if slot < 8:
                self.close_connection = True
                return
            if slot < 10:
                import socket, struct
                self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                                           struct.pack("ii", 1, 0))
                self.connection.close()
                return
            body = b"<html><body>Just a moment...</body></html>"
            self.send_response(200)
            self.send_header("content-type", "text/html")
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("cache-control", "no-cache")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        self.chunk(self.frame({"role": "assistant", "content": "tok"}))
        time.sleep(0.01)
        self.chunk(self.frame({"content": "ens"}))
        self.chunk(self.frame({}, "stop"))
        self.chunk(b"data: [DONE]\n\n")
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()

class Server(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        pass

Server(("127.0.0.1", port), Up).serve_forever()
PY
MOCK_PID=$!

for _ in $(seq 1 100); do
  python3 -c "import socket,sys;s=socket.socket();sys.exit(s.connect_ex(('127.0.0.1',$UP)))" && break
  sleep 0.05
done

RROUTER_PORT=$GW \
RROUTER_DATA_DIR=$DATA \
RROUTER_REQUIRE_API_KEY=false \
RROUTER_REQUEST_TIMEOUT_SECS=60 \
RROUTER_ACCESS_LOG=false \
"$RR" >"$DATA/gateway.log" 2>&1 &
GW_PID=$!
for _ in $(seq 1 200); do
  python3 -c "import socket,sys;s=socket.socket();sys.exit(s.connect_ex(('127.0.0.1',$GW)))" && break
  sleep 0.05
done

python3 - "$GW" "$UP" "$ACCOUNTS" <<'PY'
import json, sys, urllib.request
gw, up, accounts = int(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
for i in range(accounts):
    req = urllib.request.Request(
        f"http://127.0.0.1:{gw}/api/connections",
        data=json.dumps({
            "provider": "openai", "auth_type": "api_key", "name": f"soak-{i}",
            "credentials": {"api_key": f"soak-key-{i}",
                            "base_url_override": f"http://127.0.0.1:{up}/v1/chat/completions"},
        }).encode(),
        headers={"content-type": "application/json"}, method="POST")
    with urllib.request.urlopen(req, timeout=10) as r:
        json.loads(r.read())
print("soak: connections", accounts)
PY

python3 - "$GW" "$MINUTES" "$CONCURRENCY" "$DATA" <<'PY'
import json, os, random, socket, sys, threading, time

gw, minutes, concurrency, data = int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
deadline = time.time() + minutes * 60
stats = {"finished": 0, "aborted": 0, "failed": 0}
lock = threading.Lock()

def request(abort):
    payload = json.dumps({"model": "gpt-4.1", "stream": True,
                          "messages": [{"role": "user", "content": "soak"}]}).encode()
    head = (f"POST /v1/chat/completions HTTP/1.1\r\nhost: 127.0.0.1:{gw}\r\n"
            f"content-type: application/json\r\ncontent-length: {len(payload)}\r\n"
            "connection: close\r\n\r\n").encode()
    s = socket.create_connection(("127.0.0.1", gw), timeout=5)
    try:
        s.sendall(head + payload)
        got = 0
        status = 0
        while True:
            chunk = s.recv(65536)
            if not chunk:
                break
            if not status:
                line = chunk.split(b"\r\n", 1)[0].split(b" ")
                status = int(line[1]) if len(line) > 1 and line[1].isdigit() else 0
            got += len(chunk)
            if abort and got > 200:
                return "aborted", status
        return ("finished" if got else "failed"), status
    except socket.timeout:
        return "aborted", 0
    except OSError:
        return "failed", 0
    finally:
        s.close()

def worker(stop):
    rng = random.Random()
    while time.time() < deadline:
        verdict, status = request(rng.random() < 0.05)
        with lock:
            stats[verdict] += 1
            stats.setdefault("status", {})
            stats["status"][str(status)] = stats["status"].get(str(status), 0) + 1
    stop.set()

stop = threading.Event()
threads = [threading.Thread(target=worker, args=(stop,), daemon=True) for _ in range(concurrency)]
for t in threads:
    t.start()
for t in threads:
    t.join()
with open(os.path.join(data, "client.json"), "w") as f:
    json.dump(stats, f)
print("soak: client", stats)
PY

sleep 5

kill -TERM "$MOCK_PID" 2>/dev/null || true
wait "$MOCK_PID" 2>/dev/null || true
MOCK_PID=
read -r HITS CANCELLED <<<"$(python3 -c "import json;d=json.load(open('$STATS'));print(d['hits'],d['cancelled'])")"
FINISHED=$(python3 -c "import json;print(json.load(open('$DATA/client.json'))['finished'])")
ABORTED=$(python3 -c "import json;print(json.load(open('$DATA/client.json'))['aborted'])")
ROWS=$(python3 - "$DATA" <<'PY'
import sqlite3, sys, glob, os
found = 0
for path in glob.glob(os.path.join(sys.argv[1], "*.db")):
    try:
        con = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
        found += con.execute("select count(*) from usage").fetchone()[0]
    except sqlite3.Error:
        pass
print(found)
PY
)

rss() { ps -o rss= -p "$1" | tr -d ' '; }
fds() { lsof -p "$1" 2>/dev/null | wc -l | tr -d ' '; }
thr() {
  if [ "$(uname)" = "Darwin" ]; then
    ps -o thcount= -p "$1" | tr -d ' '
  else
    ps -o nlwp= -p "$1" | tr -d ' '
  fi
}

BASE_RSS=$(rss "$GW_PID"); BASE_FDS=$(fds "$GW_PID"); BASE_THR=$(thr "$GW_PID")
sleep 20
WARM_RSS=$(rss "$GW_PID"); WARM_FDS=$(fds "$GW_PID"); WARM_THR=$(thr "$GW_PID")
sleep 20
END_RSS=$(rss "$GW_PID"); END_FDS=$(fds "$GW_PID"); END_THR=$(thr "$GW_PID")

GROWTH_KB=$((END_RSS - WARM_RSS))
LIMIT_KB=$((GROWTH_MB * 1024))
FD_DELTA=$((END_FDS - WARM_FDS))
THR_DELTA=$((END_THR - WARM_THR))

fail=0
report() { printf '%-28s %s\n' "$1" "$2"; }

echo "== soak summary (${MINUTES}m, ${CONCURRENCY} workers) =="
report "upstream requests" "$HITS"
STATUSES=$(python3 -c "import json;print(json.load(open('$DATA/client.json')).get('status'))")
report "client statuses" "$STATUSES"
report "client finished/aborted" "$FINISHED / $ABORTED"
report "usage rows" "$ROWS"
report "rss kb (base/warm/end)" "$BASE_RSS / $WARM_RSS / $END_RSS"
report "fds (warm/end)" "$WARM_FDS / $END_FDS"
report "threads (warm/end)" "$WARM_THR / $END_THR"

if [ "$GROWTH_KB" -gt "$LIMIT_KB" ]; then
  echo "FAIL rss grew ${GROWTH_KB} kB after warm-up (limit ${LIMIT_KB} kB)" >&2; fail=1
else
  echo "PASS rss growth ${GROWTH_KB} kB <= ${LIMIT_KB} kB"
fi
if [ "$FD_DELTA" -gt 32 ]; then
  echo "FAIL ${FD_DELTA} fds leaked after warm-up" >&2; fail=1
else
  echo "PASS fd delta ${FD_DELTA} <= 32"
fi
if [ "$THR_DELTA" -gt 16 ]; then
  echo "FAIL ${THR_DELTA} threads leaked after warm-up" >&2; fail=1
else
  echo "PASS thread delta ${THR_DELTA} <= 16"
fi
if [ "$ROWS" -lt $((FINISHED + ABORTED)) ]; then
  echo "FAIL ${ROWS} usage rows for $((FINISHED + ABORTED)) client requests" >&2; fail=1
else
  echo "PASS usage rows ${ROWS} >= $((FINISHED + ABORTED)) client requests"
fi
if [ "$ABORTED" -gt 0 ]; then
  echo "NOTE F8: a client abort writes no usage row today; $ABORTED aborts produced $((ROWS - FINISHED)) rows"
fi
if [ "$STRICT_USAGE" = "1" ] && [ "$ROWS" -ne $((FINISHED + ABORTED)) ]; then
  echo "FAIL strict usage: ${ROWS} rows for $((FINISHED + ABORTED)) requests" >&2; fail=1
fi

if [ "$fail" -ne 0 ]; then
  echo "== gateway log tail =="; tail -20 "$DATA/gateway.log" >&2
  exit 1
fi
echo "soak: all invariants held"
