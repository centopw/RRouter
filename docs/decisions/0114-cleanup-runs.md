# 0114 — Clean-up runs: what was deleted, when, and why it waited

- **Status:** Accepted
- **Date:** 2026-12-23
- **Deciders:** maintainers
- **Supersedes:** nothing

## Context

The retention sweep was the one job an operator could not see. It ran ten seconds after
start and then slept a day, so:

1. With Redis configured, a run that found the `retention` lease still held by the
   previous instance (300 s) skipped the day, not the attempt, and the next try was 24 h
   out. A restart could therefore skip a whole day's deletion.
2. A failed `DELETE` was logged and reported as `0`, which reads as success.
3. Nothing recorded when the sweep ran, how long it took, what it removed, or what failed.
   The only evidence was a log line.
4. If the settings could not be read, the sweep fell back to *other* limits and deleted by
   them. Unknown limits meant "delete by the config file", not "delete nothing".
5. The scheduled sweep and `POST /api/settings/retention/sweep` could run at once, both
   deleting from the same tables.
6. A new limit saved in the UI waited for the next 24 h tick.
7. The runtime settings page could say captures are kept forever: `GET /api/settings`
   shows `usage_retention_days: 0` when the key is unset, while the sweep reads the config
   file's `usage_retention_days`. The page was reading the wrong number, not a wrong sweep.

The data side of the same question is an audit: every table that grows with traffic should
name the limit that stops it growing, or be listed as a gap.

## Decision

**A sweep is due, not scheduled.** The scheduler wakes every five minutes, reads the stored
run log and asks one question — is a sweep due? — and only then takes the gate and the
lease. Nothing is pinned to a wall clock, so a restart neither skips a day nor repeats one.

**Due** is computed from the run log, in `next_due_at`:

| Stored state | Due at |
| --- | --- |
| no successful run, or a limit fingerprint different from the last successful run | now |
| last successful run under the same limits | `last_success_at + 24 h` |
| last run had errors | `last_finished_at + backoff` |

Backoff is 5 min doubling per consecutive failed run, capped at 1 h, and it is reset by a
run with no errors. Because a limit change is "due now", a saved limit takes effect on the
next check instead of the next day; a settings save also notifies the scheduler directly, so
the usual wait is milliseconds. A limit fingerprint is the five day counts in force; saving
an unrelated key does not move it.

**A skipped or failed attempt never consumes the period.** Nothing is written when the
process cannot start a run (gate busy, lease held elsewhere), and a run with errors keeps
`last_success_at` where it was and moves only `consecutive_failures`, so the next check
retries.

**Limits are read fail-closed.** `GET /api/settings/retention` and the sweep resolve the
limits through one function, `settings::retention_limits`, which names each limit's
`days` and its `source`:

| source | meaning |
| --- | --- |
| `settings` | the key is stored in the UI settings blob |
| `config` | `usage_retention_days` from the config file, and nothing stored overrides it |
| `usage` | this limit is unset and follows the usage limit |
| `default` | nothing sets it and there is nothing to inherit (0 days, keep) |

A stored value that is not a whole number of days in `0..=3650` is an error, not a zero: the
sweep then deletes nothing by age, records the error under `settings`, and still runs the
steps that need no limit (cache expiry, session expiry, orphaned capture blocks).

The stored settings blob must be a JSON object. A blob that is not valid JSON, or that is
valid JSON of the wrong shape (`null`, `[]`, a string), is a storage error everywhere it is
read — `GET /api/settings`, `PUT /api/settings`, `GET /api/settings/retention`, the sweep —
and is never treated as "no settings, so use the config file". That distinction is the
whole point: an empty root used to mean every key is absent, which meant the configured
`usage_retention_days` applied and the sweep deleted by it. Refusing the write as well means
a broken blob is repaired on disk (or its row deleted) rather than overwritten blind by the
next save.

**One run at a time, for as long as it takes.** Each `AppState` owns a `RetentionGate`: a
`tokio::sync::Mutex` for exclusivity inside the process and an `AtomicBool` for the
`active` flag the status endpoint reports. The run takes the Redis lease `retention` and
renews it every 60 s while it works (the lease TTL is 300 s), so a sweep that outlives the
TTL keeps the lease and a second replica does not start. The renewal is owned by the run,
not by the process: it lives in a guard on the sweep's stack and stays alive until the run
is written to the log, so a cancelled request drops the guard and stops the renewal instead
of leaving it renewing a lease for a sweep nobody is running. A renewal that finds the lease
taken marks the run lost; the step loop sees that between steps, stops, and records
`errors.lease`. Only then does the same replica release the lease with a delete-if-owner
script, so the renewal cannot re-take it and the next replica does not wait out the TTL.
With no Redis configured the renewal task is not spawned at all and the release is a no-op:
a single-process deployment pays nothing for this.

A manual request while a run is in flight answers `409` (in-process gate) or `409` naming
the lease (another replica); a request during shutdown answers `503`. Shutdown sets a flag
the step loop checks between steps, so a long run stops at the next boundary and records
what it managed to do.

**Due is asked again inside the gate and the lease.** `check_now` reads the log once before
taking anything, as a cheap filter for the five-minute tick; the answer that counts is the
one it asks after the gate and the lease are held, where a manual run cannot slip in between.
Not due there means: release the lease, record nothing, return without sweeping. The manual
path never asks — "run now" runs — so `StartError` carries only the reasons a run cannot
start (busy, another replica's lease, shutting down) and no caller holds an answer it cannot
receive.

**Every step is recorded, and one failing step never stops the others.** The run log is one
JSON document under the key `maintenance:retention` in the existing settings storage
(`kv_settings` on Postgres, the gateway's `settings` table on SQLite, through
`Store::get_kv_setting`/`set_kv_setting` and their SQLite twin) — no migration, and no
change to the migration rules of
[0112](0112-capture-blocks.md). It holds the last 20 runs newest first, plus
`last_success_at`, `last_finished_at`, `consecutive_failures` and the limit fingerprint.

```json
{
  "limits": {
    "usage": {"days": 30, "source": "settings"},
    "attempts": {"days": 30, "source": "usage"},
    "captures": {"days": 7, "source": "settings"},
    "audit": {"days": 30, "source": "usage"},
    "system_logs": {"days": 0, "source": "default"}
  },
  "active": false,
  "next_due_at": 1766188800,
  "runs": [
    {
      "started_at": 1766102400,
      "finished_at": 1766102402,
      "trigger": "automatic",
      "removed": {"usage": 412, "attempts": 88, "captures": 3, "capture_orphans": 1,
                  "audit": 0, "cache": 12, "sessions": 2},
      "errors": {}
    }
  ]
}
```

`GET /api/settings/retention` answers that document; `next_due_at` is `null` while a run is
active, because the answer depends on how it ends. `POST /api/settings/retention/sweep`
keeps its flat per-kind counts and adds `errors` to them.

**The wording lives in the frontend.** `ui/src/pages/settings/cleanup-status.ts` turns the
status into "last clean-up, what it removed, what failed and the next step, when the next is
due" and `capture-retention.ts` renders the capture limit from the same limits the sweep
uses, including its source. Neither computes a limit of its own.

**Deletes stay in small paused batches.** `prune_chunked` still deletes `PRUNE_CHUNK` rows,
commits, and pauses; the sweep adds a 50 ms pause between steps so the writer is not
monopolised and the shutdown flag gets a chance to be seen. The capture-block conversion and
orphan passes are untouched and still run in every sweep, including when captures are kept
forever.

## Which tables have a limit

Every table that grows with traffic, and the limit that stops it. "No setting" means the
bound is fixed in code or follows another table.

| Table | Limit |
| --- | --- |
| `usage` | `usage_retention_days` |
| `attempts` | `attempts_retention_days` (inherits the usage limit) |
| `request_captures` | `capture_retention_days` (inherits the usage limit) |
| `capture_blocks` | the capture cutoff, through `prune_captures` |
| `compression_events` | the usage cutoff |
| `context_snapshots`, `context_tool_groups` | the usage cutoff |
| `doctor_runs`, `doctor_findings` | the usage cutoff, keeping the 30 newest runs |
| `audit_events` | `audit_retention_days` (inherits the usage limit) |
| system log file | `system_log_retention_days` |
| `user_sessions` | their own expiry, no setting |
| `response_cache`, `semantic_cache` | their TTL and entry caps, no setting |
| `events_outbox` | delivery and the webhook prune, no setting |
| `quota_ping_samples` | 35 days in `provider_usage`, no setting |
| `doctor_dismissals` | one row per distinct finding fingerprint |
| `connection_stats`, `quota_pings` | one row per connection |
| `data_migrations` | one row per migration |
| `probe_runs` | **none** — pruned only when a run is orphaned |
| `eval_runs`, `eval_results` | **none** — deleted with their suite |
| `credit_ledger` | **none** — one row per credit mutation |

The three gaps are reported to the coordinator as findings, not closed with invented
settings: no existing limit covers probes, eval history or the credit ledger, and a new
setting per table is a policy decision, not a clean-up fix. Configuration tables
(`connections`, `api_keys`, `models`, `combos`, `teams`, `users`, `prompt_templates`,
`model_presets` and their versions) grow with what the operator configures, not with
traffic; `model_preset_versions` is bounded by `prune_versions`.

## Consequences

- A restart resumes an overdue sweep within five minutes instead of a day, and a failed run
  retries in five minutes instead of a day.
- The status endpoint and the sweep can never disagree about a limit, because both call
  `settings::retention_limits`, and each limit's source is visible where the operator set
  it.
- A hand-edited or truncated settings blob now stops the sweep instead of quietly changing
  which limits it deletes by.
- Saving an unrelated settings key no longer pins the usage limit to the UI's default `0`,
  which used to turn age-based deletion off on the first save.
- The run log costs one extra row read per check and one write per run.
- `next_due_at` is an instant in the past when a sweep is overdue; that is deliberate — the
  page says "due now", and a run in flight reports `null`.

## Known ceiling

- The Redis lease, its renewal and the delete-if-owner release are not covered by the
  in-tree tests: the suite has no Redis. The gate, the due calculation (including the
  re-check inside the gate), the backoff, the fail-closed paths, the overlap refusal and the
  history bound are all tested.
- The five-minute check means a policy change saved while the gateway is stopped is picked
  up on the first check after start, and one saved while it runs is picked up on the next
  wake, not at the moment of the write. The status endpoint always shows the limits in
  force, so the page never disagrees with the sweep even before it wakes.
- A run records the steps it reached: if shutdown stops it after `captures`, the audit and
  cache steps are missing from that run rather than reported as zero, and the run carries
  the `shutdown` error so the next start picks the work up.

## Where in the code

- `crates/rrouter-gateway/src/maintenance.rs` — `RetentionGate` (`begin`, `is_active`,
  `stop`, `wake`), `Lease` (renewal guard), `spawn_retention`, `check_now`, `sweep_now`,
  `admit`, `sweep`, `still_due`, `sweep_steps`, `next_due_at`, `retry_delay`,
  `load_log`/`persist_run`, `release_lease`, `retention_status`,
  `spawn_capture_conversion`.
- `crates/rrouter-gateway/src/redis_coord.rs` — `release_lease` (`RELEASE_LEASE_LUA`).
- `crates/rrouter-gateway/src/settings.rs` — `RetentionLimits`, `Limit`, `LimitSource`,
  `retention_limits`, `limits_of`, `days_in_force`, `read_store_value`,
  `write_store_value`.
- `crates/rrouter-gateway/src/state.rs` — the `retention` gate on `AppState`.
- `crates/rrouter-gateway/src/routes/operations/settings.rs` — `retention_status`,
  `sweep_now` (the `409`/`503` answers).
- `crates/rrouter-gateway/tests/integration/ops/retention.rs` — the behaviour tests.
- `ui/src/pages/settings/cleanup-status.ts`, `capture-retention.ts` — the wording.
