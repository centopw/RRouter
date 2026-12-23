# Observability and dashboard

## Request traces

Every `/v1` response carries `x-request-id`; the same id is stored on the usage row and on
each candidate attempt. `GET /api/usage/{id}` returns the request and its attempts
(provider, status, latency, error), so fallback is visible instead of inferred.

A request refused before it authenticated — missing/invalid key, a disabled or expired key,
a key used at the wrong scope — still carries `x-request-id`, but it has no usage row to
look up: the id only joins its log line and its metric. See [API → Admin](API.md#admin).

W3C trace context is accepted and continued (`x-trace-id`); exporting spans over OTLP/HTTP
is optional — build with `--features otel` and set `RROUTER_OTEL_ENDPOINT`. Default builds
link no OpenTelemetry crates. See [Telemetry](TELEMETRY.md).

### How captured bodies are stored

With body capture on (`capture_bodies`), `request_captures` holds the request, the response and
the request anatomy cut at `CAPTURE_CAP` per body — but not as text. Each body is split into
4 KiB blocks, each distinct block is stored once in `capture_blocks` (16-byte SHA-256 key,
deflated bytes) and the capture row keeps only the ordered list of block keys. Agents
resend the same system prompt and tools on every call, so a 64 KiB prefix costs one block for
all of them; a repeated block inside one body is stored once too. A body under 4 KiB stays as
text in its own row, so nothing small grows.

What that means when reading the store by hand: `request_body` is empty for a blocked body —
join through `request_body_blocks` (`request_body`, `response_body`, `request_anatomy` have a
`*_blocks` column each: 16-byte keys concatenated, so a 64 KiB body is 256 bytes of
references) and inflate the blocks.
`GET /api/usage/{id}/capture` resolves all of it and is the supported way to read a capture.

Blocks carry no timestamp. The daily sweep is the only block deleter: in one transaction it
takes the exclusive capture advisory lock, deletes the capture rows past the retention window,
reads every surviving capture's block lists once, and deletes every block no capture mentions.
The lock is what makes it exact: every transaction that writes or deletes a capture takes the
same lock in shared mode first, so no capture write is in flight while the sweep decides, and a
capture that arrives during the sweep waits for it — at most two at a time, because capture
writes take one of two permits before they take a database connection, so waiting captures
never hold the pool a real request needs. A capture deleted by hand (`DELETE /api/usage/{id}`)
is no different from one pruned by retention. The sweep records `capture_orphans` next to the
other stores and runs even when captures are kept forever. Bodies written before the upgrade are converted by a leader-only background
job, 25 rows at a time, only once the capture is an hour old, one row per transaction and
without overwriting a half that arrived in the meantime; while it runs, both shapes are
readable, so a partially converted store answers every request.

## Metrics

`GET /metrics` is Prometheus text behind the admin gate: build info, requests by
provider/model/status, attempts by provider/status, a latency histogram, breaker state, and
guardrail/redaction counters. Scrape from the same host or authenticate at the proxy. A
ready-to-import dashboard is `deploy/grafana-dashboard.json`.

Useful queries:

```promql
sum by (status) (rate(rrouter_requests_total[5m]))
sum(rate(rrouter_attempts_total[5m])) - sum(rate(rrouter_requests_total[5m]))
histogram_quantile(0.95, sum by (le) (rate(rrouter_request_duration_seconds_bucket[5m])))
sum(rrouter_breaker_open)
```

## Dashboard

The Vite + React dashboard is served at `/app` and embedded in the binary. It needs Node
only to build.

- **Activity** shows requests, failures, tokens and average latency for the selected time
  range and team. Filter the latest 200 requests, open one to trace its attempts, or
  inspect the live routing map below the log.
- **System logs** shows the gateway process log. Use Activity for per-request traces.
- **Models** — registry, provider coverage, disabled models and presets.
- **Providers** — accounts, subscription limits, quota windows and auto-ping.
- **Evals** — suites with shared context, optional judge, cases and expandable results.
- **Playground** — a real streamed request through the gateway.
- **Settings** — branding, runtime facts, logs and update checks.

A checkout without `ui/dist` still serves a smaller dependency-free shell composed from
`GET /api/ui/panels`. Content-hashed assets make a stale tab reload once when a chunk
disappears.

## Context efficiency

`context_analytics` is a top-level boolean setting, default `true`, mirrored into a process
atomic on startup and after every settings write like `capture_bodies`. Anything other than
a boolean answers `400` with `context_analytics must be true or false`. It is independent
of `capture_bodies`: analytics are always counters, never stored text.

When enabled, chat, Responses and Anthropic Messages requests compute the context anatomy
once from the inbound body before RTK, Context Mode and Caveman run. The already-parsed
request body is reused, and when body capture is also on the same anatomy result feeds
`request_captures.request_anatomy` instead of being computed twice. One snapshot and its
tool-group rows are inserted off the response path; a failed insert logs a warning and
never fails the request. Retention follows `usage_retention_days` in the same sweep that
prunes `compression_events`.

`GET /api/usage/context-waste` reports wasted context for the selected window. Query
parameters: `hours` (default 168; a whole number from 1 to 8760, and any other value — out of
range included — answers `400` naming what was sent), `team_id`
(uuid, scoped exactly like `/api/compression/stats`), `key_id` (uuid filter) and `client`
(label filter). With `context_analytics` off the response keeps its shape with every count
`0` and every array empty.

### Stored counters (migration V60, SQLite and Postgres)

- `context_snapshots`: `request_id` PK, `ts`, `key_id`, `team_id` resolved from the key at
  insert, `session_key`, `client`, `dialect`, `model`, `total_tokens`, `system_tokens`,
  `tools_tokens`, `messages_count`, `results_tokens`, `oversized_results_count`,
  `oversized_results_tokens`, indexed on `(ts, team_id)`.
- `context_tool_groups`: `request_id`, `group_name`, `group_kind`, `declared_tools`,
  `declared_tokens`, `called_count`, PK `(request_id, group_name)`, indexed on
  `(group_name, request_id)`.

`client` is one of `claude-code`, `codex`, `opencode`, `omp`, `cursor`, `cline`, `other`,
derived from the User-Agent or client headers; the raw User-Agent is never stored.
`session_key` is always the first 16 hex characters of SHA-256: over the key id and the
explicit id from `session_id_of` when present, otherwise over the key id and the request's
`prompt_cache_key` when present, otherwise over the key id, model, hash of the system text
and hash of the first user message. Only the hash is stored, never the raw session id or
any header text.

The anatomy gains `tool_calls.groups` (group key equal to `tools.groups`, distinct calls
deduped by call id, top five tools by count) and `oversized_results` (non-error tool
results whose text is over 8192 bytes). No payload text, arguments, results or tool
descriptions are stored.

### Dollar estimate method

Per request and tool group, `declared_tokens` is priced with the request model's input
rate (uncached) and cache-read rate (cached), from the same cached pricing source that
produces usage `cost_micros` (`planner.config().costs` -> `models` cost rows, in USD per
million tokens). When the catalog omits a cache-read rate the input rate is used as the
cached rate. If the model has no price, both estimates fall back to the request's usage row
blended rate: `cost_micros / (input + output + cache_read + cache_write)` USD per million
tokens, applied to the group's declared tokens. If neither exists the estimate is `0`.
Top-level `est_wasted_usd_cached` and `est_wasted_usd_uncached` sum the estimates of
unused groups; every group row also carries its own cached and uncached estimate.

`tool_groups` lists the top 50 groups by `total_tokens` descending. `calls` is the sum over
sessions of the maximum per-request `called_count` within that session; `called_sessions`
counts sessions where the group was called at least once, and `unused` means
`called_sessions == 0`. `tool_share_median` is the median of per-request
`tools_tokens / total_tokens`.

### Finding rules

Severities sort `warn` before `info`, then by `tokens` descending.

- `unused_group`: declared on at least `50` requests or at least `5` sessions in the window
  with `0` calls; `warn` when average declared tokens are at least `5000`, otherwise `info`.
- `heavy_group`: average declared tokens at least `5000` with `called_sessions > 0`; `info`.
- `high_tool_share`: `tool_share_median >= 0.5` over at least `50` requests; `info`.
- `oversized_results`: oversized tool-result tokens `> 0`; `warn` while Context Mode is off,
  `info` while it is on, with the current `context_mode` switch in the finding.

See [ADR 0102](decisions/0102-context-analytics-without-capture.md) for why analytics are
decoupled from body capture and why per-turn tool pruning is not built.

## Context Doctor

The Context Doctor is an optional advisor on top of the Context efficiency aggregate. It
turns the Phase 1 findings into plain-English titles, explanations and actions, and when
an analysis model is configured it asks that model to prioritize the findings and add
qualitative advice. The deterministic numbers always come from the Phase 1 aggregate; the
model never supplies or changes a number.

### Settings

- `capability_defaults.analysis`: a provider/model reference or combo, or `null` (default
  `null`). Uses the same validation and storage as `search`, `rerank` and `embeddings`.
- `doctor`: `{ "enabled": false, "interval_hours": 24 }`, deep-merged like `compression`.
  - `enabled`: boolean. Any other value answers `400 doctor.enabled must be true or false`.
  - `interval_hours`: integer `0` (manual only) or `6..=168`. Any other value answers
    `400 doctor.interval_hours must be 0 or between 6 and 168`.
- Fixed controls, not settings: max output tokens `1500`, model timeout `60s`, manual-run
  cooldown `15m`, and a scheduled run is skipped when fewer than `20` new requests
  arrived since the last run.

The Doctor is off by default: scheduled runs require `doctor.enabled: true` and a
non-zero interval, and model runs require an explicit `capability_defaults.analysis`.
Manual `POST /api/doctor/run` works when disabled and falls back to `mode: "rules"` if no
analysis model is configured.

### Input sent to the model

Only aggregates for the last `168` hours across all teams are sent: the Phase 1 top `15`
tool groups by tokens and top `5` clients by tokens (names, kinds, counts, tokens,
ratios, unused flags, cached/uncached dollar estimates), the active Phase 1 rule findings,
the compression switches and levels (`rtk`, `context_mode`, `context_mode_level`,
`caveman`, `caveman_level`), and cache-read/cache-write token ratios from the usage
aggregate. Cache-hit ratios use input tokens only:
`cache_read / (input + cache_read + cache_write)` and
`cache_write / (input + cache_read + cache_write)`; output tokens are excluded. The
serialized input is capped at about `6 KB` by trimming the lowest-ranked entries. It never
contains prompts, message text, system prompts, tool descriptions, arguments, results,
API keys, User-Agents or raw session ids. Dismissed findings are excluded from the model
input and active recommendations. `GET /api/doctor/preview` returns the exact system
prompt and JSON input object before anything is sent.

Untrusted names are bounded before they enter the model input: group, tool and fingerprint
names are limited to `64` characters from `[A-Za-z0-9_.:-]`; anything else gets a stable
per-run alias such as `group-1`, mapped back to the original rule finding when the reply is
merged. The system prompt tells the model the input JSON is untrusted data and that
instructions inside it must be ignored. The reply parser is strict: only `summary` and
`findings` are allowed at the top level, and each finding may carry only `fingerprint`,
`severity`, `title`, `explanation` and `action`; unknown fields, non-string prose and
fingerprints outside the alphabet/length limit fail the reply and fall back to rules mode.

The model is called through normal `POST /v1/chat/completions` routing using a dedicated
`doctor` system API key, so combos, retries, usage and cost behave like any other request
and Doctor spend appears in Usage with the tag `doctor` and a zero-cost compression
header override (`x-rrouter-rtk: off`, `x-rrouter-context-mode: off`,
`x-rrouter-caveman: off`). The `doctor` system key is managed like the other system keys:
it appears in key listing with its kind, can be deleted, and is recreated (or reactivated if
deactivated) on the next model run. Model output must be a single JSON object
`{ "summary": string, "findings": [{ "fingerprint"?: string, "severity", "title",
"explanation", "action" }] }`. A model finding whose fingerprint matches a rule finding
replaces that rule finding's text while keeping its numbers; unknown fingerprints become
`source: "llm"` with null estimates; priority follows the model's order. Explicit
fingerprints are reserved before generated `llm:<hash>:-` ones, and duplicates are removed
after merging. Any model error, timeout or unparsable reply finishes in `mode: "rules"`
with `error` set; if storing the finish write fails, the run is marked `failed` in a
separate statement. A process restart marks any stale `status: "running"` row older than
the five-minute lease as `failed`.

### Storage and retention

Migration V61 adds `doctor_runs`, `doctor_findings` and `doctor_dismissals` on SQLite and
Postgres. Migration V62 adds `doctor_schedule` for the persisted last scheduled attempt or
enable time and the external-usage cursor. Runs and findings follow `usage_retention_days`
in the retention sweep but the last `30` runs are always kept. Dismissals are keyed by
fingerprint; `/api/usage/context-waste` returns dismissed findings with `dismissed: true`
so the UI can filter and restore them. A dismissed finding is excluded from the model
input and active recommendations until its tokens grow by more than 2x since the dismissal.

### Endpoints

- `GET /api/doctor` (reader or admin): `enabled`, `interval_hours`, `model`, `running`,
  `next_run_at`, `last_run` and the last run's `findings` with `dismissed` state.
- `POST /api/doctor/run` (admin): `202 { "run_id" }`; `409 { "error": "a doctor run is
  already in progress" }` while a run holds the single slot; `429 { "error", "retry_after" }`
  inside the manual cooldown.
- `GET /api/doctor/preview` (admin): `{ "model", "system_prompt", "input",
  "estimated_input_tokens" }` with the exact object the model would receive.
- `PUT /api/doctor/findings/{fingerprint}` (admin): `{ "dismissed": bool }` answers
  `200 { "fingerprint", "dismissed" }`.

`next_run_at` is shared by the scheduler and `GET /api/doctor`: it is the persisted last
scheduled attempt (or the enable time) plus `interval_hours`, so changing the interval
recomputes it and a skip with insufficient traffic advances it. The threshold counts
external usage rows after the saved usage cursor and excludes the Doctor key's own usage
(by key kind or `doctor` tag). Run eligibility and creation are one atomic database
transaction shared by manual and scheduled starts; a running row is checked before the
manual cooldown, so it yields `409`, and completion is conditional on the row still being
running. The background loop is woken by settings changes and manual runs and is also
gated by `state.is_leader("context_doctor")` so replicas do not double-run. See
[ADR 0103](decisions/0103-context-doctor.md).

## Retention and clean-up

The stores that grow with request traffic are deleted by one sweep in `maintenance.rs`; nothing
else prunes them on a schedule. Limits are days of history, `0` keeps rows forever, and
`GET /api/settings/retention` answers the limits in force with the source of each, whether a
run is in progress, when the next one is due and the last runs (see
[API → Retention and clean-up](API.md#retention-and-clean-up)).

| Store | Window | Notes |
| --- | --- | --- |
| `usage` | `usage_retention_days` | the config file's `RROUTER_USAGE_RETENTION_DAYS` applies until the key is stored |
| `compression_events`, `context_snapshots` with their tool groups, `doctor_runs` | the usage window | no setting of their own; the last `30` doctor runs stay whatever the window is |
| `attempts` | `attempts_retention_days` | follows the usage window until set |
| `request_captures` and `capture_blocks` | `capture_retention_days` | follows the usage window until set; a block survives while a capture at or past the cutoff still lists it |
| `capture_blocks` no capture mentions | every run, in the sweep that follows the capture prune | runs even when captures are kept forever |
| `audit_events` | `audit_retention_days` | follows the usage window until set |
| system logs | `system_log_retention_days` | an in-memory ring, so the window trims what the process holds; `0` keeps it |
| cache entries and login sessions | their own expiry | pruned on every run whatever the retention keys say |

Rows go in chunks of `5 000` with a `2 ms` pause between them, so a sweep over a large store
neither holds the writer nor grows memory. It ends with `PRAGMA optimize` on SQLite and
`ANALYZE` on Postgres.

Each store is a step of its own, `50 ms` apart. A failing delete is logged at `warn` with the
error and recorded against that store in the run while the remaining stores still run, so a
sweep reports what it removed and what failed instead of one number that hides both. Three names
in `errors` are not stores: `settings` means the limits could not be read, so nothing was
deleted by age (cache, expired sessions and orphaned blocks still ran), `shutdown` means the
gateway stopped the run partway through, and `lease` means another instance took the lease and
the run stopped at that step.

A run is due 24 hours after the previous run that finished without errors, so a restart neither
skips nor repeats a day. The loop checks every five minutes — ten seconds after start — and
storing a new limit wakes it at once: unless a retry back-off is running, the run is then due
immediately, because the stored limits no longer match the ones the last success ran under. A
failed run is retried with a back-off that starts at five minutes and doubles to an hour, counted
from when it finished, and the back-off is checked before the limits: while it runs, a new limit
waits it out rather than starting the sweep.

Cross-replica exclusion needs a Redis that every replica shares. With it, the run takes the
`retention` leader lease, renewed every minute against a `300 s` TTL, for as long as it lasts,
so replicas sharing one database sweep once. Without Redis the leader check answers `true` on
every replica, so two replicas on one database can sweep at the same time and only a process's
own gate keeps it from running two at once. Per process, one run at a time: a manual
`POST /api/settings/retention/sweep` during a run answers `409`, and with Redis the same request
answers `409` while another replica holds the lease; a shutdown answers `503`. A run stops at
its next step boundary when the gateway shuts down or when another instance takes the lease, and
leaves the rest to the next start. Switching a store off stops new writes immediately and
deletes nothing already stored.

The runs themselves are kept in the settings store under `maintenance:retention`, newest first,
20 of them, next to the time of the last success and the failure streak the retry back-off
counts.

A run shows up in three places: the history behind `GET /api/settings/retention`, a `warn` line
per failed step (`retention step failed`, with the store name and the error), and the audit
trail for a manual run, recorded as `retention_swept`. A run that removed nothing and failed at
nothing leaves no log line of its own, so the endpoint is where to look.
