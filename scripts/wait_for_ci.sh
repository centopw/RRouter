#!/bin/sh
# Block until the CI workflow has finished on <sha>, and fail unless it succeeded.
# release.yml uses this so a tag only publishes a commit that already passed CI, and so the
# image CI built for that commit can be re-tagged instead of rebuilt.
#
#   GH_TOKEN=... scripts/wait_for_ci.sh <sha> [timeout-seconds]
set -eu

sha="${1:?usage: wait_for_ci.sh <sha> [timeout-seconds]}"
timeout="${2:-1800}"
deadline=$(( $(date +%s) + timeout ))
gh_failures=0
err_file="$(mktemp)"
trap 'rm -f "$err_file"' EXIT

while :; do
  # Newest push or workflow_dispatch run of ci.yml for exactly this commit (a tag and its
  # main push race, so the run may not exist for the first few polls). pull_request runs are
  # excluded because they do not publish the sha-<short> image.
  if row="$(gh run list --workflow ci.yml --commit "$sha" --limit 20 \
    --json status,conclusion,databaseId,url,event \
    --jq '[.[] | select(.event == "push" or .event == "workflow_dispatch")] | if length > 0 then .[0] | "\(.status) \(.conclusion) \(.databaseId) \(.url)" else "" end' 2>"$err_file")"; then
    gh_failures=0
  else
    rc=$?
    gh_failures=$((gh_failures + 1))
    err_msg="$(cat "$err_file")"
    echo "gh run list failed (attempt ${gh_failures}/3, exit ${rc}): ${err_msg}" >&2
    if [ "$gh_failures" -ge 3 ]; then
      echo "aborting after ${gh_failures} consecutive gh failures" >&2
      exit 1
    fi
    row=""
  fi
  case "$row" in
    "completed success "*)
      set -- $row
      run_id="$3"
      url="$4"
      echo "CI passed (run $run_id): $url"
      if [ -n "${GITHUB_OUTPUT:-}" ]; then
        echo "run_id=$run_id" >> "$GITHUB_OUTPUT"
      fi
      exit 0
      ;;
    "completed "*) echo "CI did not pass on $sha: $row" >&2; exit 1 ;;
  esac
  if [ "$(date +%s)" -ge "$deadline" ]; then
    echo "timed out after ${timeout}s waiting for CI on $sha (last state: ${row:-no run found})" >&2
    exit 1
  fi
  echo "waiting for CI on $sha (${row:-no run yet})"
  sleep 15
done
