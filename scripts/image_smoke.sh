#!/bin/sh
# Start an RRouter image and prove it is runnable: the entrypoint starts, /health answers,
# the /data volume is writable and the built-in healthcheck passes. The runtime image is
# distroless (no shell), so starting it is the only way to know.
#
#   scripts/image_smoke.sh <image-ref>
set -eu

ref="${1:?usage: image_smoke.sh <image-ref>}"
name="rrouter-smoke-$$"
token="$name-smoke-token"
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; docker volume rm -f "$name" >/dev/null 2>&1 || true' EXIT

docker run -d --name "$name" -p 127.0.0.1::20128 -v "$name:/data" \
  -e RROUTER_ALLOW_REMOTE_ADMIN=true -e RROUTER_ADMIN_TOKEN="$token" "$ref" >/dev/null

mapping="$(docker port "$name" 20128/tcp | head -n 1)"
port="${mapping##*:}"
case "$port" in
  ''|*[!0-9]*)
    echo "failed to determine mapped host port for $name (docker port output: ${mapping:-empty})" >&2
    docker logs "$name" >&2 || true
    exit 1
    ;;
esac
base_url="http://127.0.0.1:${port}"

ok=0
for _ in $(seq 1 30); do
  if curl -fsS "${base_url}/health" >/dev/null 2>&1; then ok=1; break; fi
  sleep 1
done
if [ "$ok" -ne 1 ]; then
  echo "image never became healthy; container log:" >&2
  docker logs "$name" >&2 || true
  exit 1
fi
curl -fsS "${base_url}/health"
echo

providers_json=$(curl -fsS -H "Authorization: Bearer $token" "${base_url}/api/models/providers")
for id in azure cohere fireworks jina; do
  if ! printf '%s' "$providers_json" | grep -Eq "\"id\"[[:space:]]*:[[:space:]]*\"$id\""; then
    echo "missing community provider in /api/models/providers: $id" >&2
    exit 1
  fi
done

caps_json=$(curl -fsS -H "Authorization: Bearer $token" "${base_url}/api/capabilities")
rerank_json=$(printf '%s' "$caps_json" | tr -d '\n' | sed -n 's/.*"rerank"[[:space:]]*:[[:space:]]*\[\([^]]*\)\].*/\1/p')
for id in cohere jina; do
  if ! printf '%s' "$rerank_json" | grep -Eq "\"provider\"[[:space:]]*:[[:space:]]*\"$id\""; then
    echo "missing rerank provider in /api/capabilities: $id" >&2
    exit 1
  fi
done

# A healthy server proves the SQLite file and master key were written to the volume.
docker exec "$name" /usr/local/bin/rrouter --healthcheck
echo "image smoke ok: $ref"
