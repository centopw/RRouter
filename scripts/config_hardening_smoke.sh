#!/usr/bin/env bash
# Verify the compiled rrouter binary refuses unsafe startup configurations.
#
#   ./scripts/config_hardening_smoke.sh [path-to-rrouter]
#   RR=target/ci-e2e/rrouter ./scripts/config_hardening_smoke.sh
set -euo pipefail

BIN="${1:-${RR:-target/release/rrouter}}"
if [ ! -x "$BIN" ]; then
  echo "config-hardening-smoke: binary not found or not executable: $BIN" >&2
  exit 1
fi

TMP_DATA=$(mktemp -d)
trap 'rm -rf "$TMP_DATA"' EXIT

check_refuses() {
  local expected=$1
  local label=$2
  shift 2
  local out status=0
  out=$(env RROUTER_DATA_DIR="$TMP_DATA" "$@" "$BIN" 2>&1) || status=$?
  if [ "$status" -eq 0 ]; then
    echo "config-hardening-smoke: $label (exited 0): ${out:0:200}" >&2
    exit 1
  fi
  if ! grep -q "$expected" <<<"$out"; then
    echo "config-hardening-smoke: $label: ${out:0:200}" >&2
    exit 1
  fi
}

check_refuses "not allowed" "wildcard CORS was not rejected" \
  RROUTER_CORS_ORIGINS='*'
check_refuses "RROUTER_ALLOW_REMOTE_ADMIN" "non-loopback bind without opt-in was not refused" \
  RROUTER_HOST=0.0.0.0
check_refuses "requires RROUTER_ADMIN_TOKEN" "remote admin without a token was not refused" \
  RROUTER_HOST=0.0.0.0 RROUTER_ALLOW_REMOTE_ADMIN=true

echo "config-hardening-smoke: wildcard CORS, unguarded remote bind and tokenless remote admin refused"
