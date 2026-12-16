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
parameters: `hours` (default 168, clamped to 1..8760; non-numeric is `400`), `team_id`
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
