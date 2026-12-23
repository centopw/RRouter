#!/usr/bin/env bash
# Build RRouter from scratch and run every gate the release depends on.
#
#   ./scripts/verify.sh                 # full gate: fmt, lints, tests, release, UI, smokes
#   ./scripts/verify.sh --quick         # skip the release build and the live smokes
#   ./scripts/verify.sh --no-ui         # skip the dashboard (only with a known-good ui/dist)
#   ./scripts/verify.sh --serve         # full gate, then leave an instance on :20128
#   ./scripts/verify.sh --clean         # cargo clean first; from-scratch Rust build
#
# Every step prints PASS/FAIL; the script stops at the first failure and exits non-zero,
# so it is safe to run as a single CI/pre-merge gate. A missing tool is a failure, not a
# skip — the only way to opt out of a component is an explicit flag.
set -euo pipefail
cd "$(dirname "$0")/.."

QUICK=0
NO_UI=0
SERVE=0
CLEAN=0
for arg in "$@"; do
  case "$arg" in
    --quick) QUICK=1 ;;
    --no-ui) NO_UI=1 ;;
    --serve) SERVE=1 ;;
    --clean) CLEAN=1 ;;
    -h | --help)
      sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "verify: unknown flag '$arg' (try --help)" >&2
      exit 2
      ;;
  esac
done

BIN=target/release/rrouter
STEPS_RUN=0

step() { printf '\n\033[1m== %s\033[0m\n' "$1"; }
pass() {
  printf '  \033[32mPASS\033[0m %s\n' "$1"
  STEPS_RUN=$((STEPS_RUN + 1))
}
fail() {
  printf '  \033[31mFAIL\033[0m %s\n' "$1" >&2
  exit 1
}

# Run one command, failing the whole gate with its name on a non-zero exit.
run() {
  local label=$1
  shift
  echo "  \$ $*"
  "$@" || fail "$label"
}

need() {
  command -v "$1" >/dev/null 2>&1 || fail "required tool '$1' is not installed"
}

need cargo
need python3
need node

if [ "$CLEAN" -eq 1 ] && [ "$QUICK" -eq 1 ]; then
  fail "--clean cannot be combined with --quick (the binary is removed)"
fi
if [ "$CLEAN" -eq 1 ]; then
  step "0/11 clean build output"
  run "cargo clean" cargo clean
  pass "target/ removed"
fi

step "1/11 formatting"
run "rustfmt check" cargo fmt --all --check
pass "cargo fmt --all --check"

step "2/11 lints (workspace, all targets, all features)"
run "clippy" cargo clippy --workspace --all-targets --all-features -- -D warnings
pass "clippy -D warnings"

step "3/11 no comments"
run "no comments in Rust or dashboard TypeScript" python3 scripts/no-comments.py --check
pass "no comments in Rust sources or dashboard TypeScript"

step "4/11 test suite"
run "cargo test" cargo test --workspace --locked
run "edge relay tests" node --test edge/relay.test.mjs
run "release tooling tests" ./scripts/test-release-tools.sh
pass "workspace, edge relay and release tooling tests"

if [ "$NO_UI" -eq 1 ]; then
  step "5/11 dashboard (skipped: --no-ui)"
  printf '  \033[33mSKIP\033[0m using the committed ui/dist\n'
else
  step "5/11 dashboard (unit tests + production assets)"
  need npm
  if [ ! -d ui/node_modules ]; then
    run "npm ci" npm --prefix ui ci --no-audit --no-fund
  fi
  run "dashboard tests" npm --prefix ui test
  run "vite build" npm --prefix ui run build
  pass "dashboard tests, TypeScript and production assets"
fi

if [ "$QUICK" -eq 1 ]; then
  step "6/11 release build (skipped: --quick)"
  if [ ! -x "$BIN" ]; then
    fail "--quick needs an existing $BIN"
  fi
else
  step "6/11 release build"
  run "release build" cargo build --release --locked
  pass "binary $(du -h "$BIN" | cut -f1)"
fi

step "7/11 config hardening (the binary must refuse)"
run "config hardening" ./scripts/config_hardening_smoke.sh "$BIN"
pass "wildcard CORS, unguarded remote bind and tokenless remote admin refused"

step "8/11 surface map"
run "surface map" ./scripts/test-surface-map.sh
pass "dashboard routes, handlers and coverage map"

if [ "$QUICK" -eq 1 ]; then
  step "9/11 live smokes (skipped: --quick)"
  step "10/11 backup/restore drill (skipped: --quick)"
  step "11/11 rollback drill (skipped: --quick)"
else
  step "9/11 live end-to-end (mock upstream + real binary)"
  run "e2e smoke" python3 scripts/e2e_smoke.py
  run "oauth smoke" python3 scripts/oauth_smoke.py
  # Free mode is its own contract: import, discovery, and the reserved refs, asserted
  # against what the mock upstream actually received (pinned model, account rotation, a
  # 429 absorbed instead of surfaced).
  run "free-mode smoke" python3 scripts/free_mode_smoke.py
  if [ "$NO_UI" -eq 0 ]; then
    run "dashboard browser workflows" npm --prefix ui run test:browser
  fi
  pass "live gateway workflows"

  step "10/11 backup/restore drill"
  run "restore drill" python3 scripts/backup_restore_smoke.py
  pass "snapshot restores credentials and settings"

  # Going back a version is the other half of a backup: the previous published release
  # must start on the database this build upgraded, or the release has to say it breaks
  # that. Fetches the release once (target/rollback/), then runs in seconds; --postgres
  # runs the same drill in a throwaway container, which is the case when the Postgres
  # tests are on.
  step "11/11 rollback drill (previous release on an upgraded database)"
  if [ -n "${RROUTER_TEST_POSTGRES_URL:-}" ]; then
    run "rollback drill, sqlite and postgres" python3 scripts/rollback_smoke.py --postgres
  else
    run "rollback drill" python3 scripts/rollback_smoke.py
  fi
  pass "the previous release runs on a database this build upgraded"
fi

printf '\n\033[1m== done\033[0m\n'
printf '  %d gates passed. Run ./scripts/verify.sh --serve to keep an instance on :20128.\n' "$STEPS_RUN"

if [ "$SERVE" -eq 1 ]; then
  echo
  echo "Starting on http://127.0.0.1:20128 — Ctrl-C to stop."
  exec "$BIN"
fi
