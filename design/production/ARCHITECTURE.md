# RRouter architecture: current state and production target

Scope: the core inference engine (`crates/rrouter-*`), read from code. Every statement about
the engine cites a file and a symbol. Line numbers are omitted where a file is under active
edit by a round-1 slice (`crates/rrouter-gateway/src/proxy.rs`,
`crates/rrouter-router/src/stream_dispatch.rs`, `crates/rrouter-store/src/store.rs`); the
symbol is authoritative there.

State of the tree: `0.41.0` (`bdafad4`) plus uncommitted round-1 work. Findings marked
**landed** below are present in the working tree, not in a released binary; nothing here
claims they are verified green — that is the verifier's and the gate's job.

Inputs: [core-robustness-audit.md](core-robustness-audit.md) (F1-F15),
[competitor-gap-analysis.md](competitor-gap-analysis.md) (gap `#n` = its §2 row),
[PLAN.md](PLAN.md) (slices `R1.*`), `docs/ARCHITECTURE.md` (the short public version).

---

## 1. Current architecture

### 1.1 Shape

One Rust binary, one process, one embedded SQLite file, one compiled-in dashboard. No
Postgres, no Redis, no sidecar: `grep -ri postgres|redis` over `crates/` hits only a config
test that rejects `cache=redis` (`config.rs` `CacheMode::parse`). Tokio is multi-threaded
(`main.rs` `run()`: `Builder::new_multi_thread().enable_all()`); HTTP, background jobs and
the store writer share it.

| Crate | What it owns in code |
| --- | --- |
| `rrouter-core` | `Dialect` (6 variants: `OpenAiChat`, `OpenAiResponses`, `AnthropicMessages`, `OpenAiEmbeddings`, `GoogleCodeAssist`, `QoderAgent` — `core/src/dialect.rs:5-12`), canonical request/response/stream types, `Error` taxonomy and `is_retryable_upstream` (`core/src/error.rs`), `SseCodec` (`core/src/sse.rs`) |
| `rrouter-auth` | `ProviderSpec` registry (`registry.rs:78`, `PROVIDERS` at :245 plus build-generated `COMMUNITY_PROVIDERS` from `build.rs`), `Refresher` credential refresh (`fresh.rs`), OAuth flows, PKCE/loopback login, base-URL validation (`base_url.rs`) |
| `rrouter-store` | `Store` (`store.rs:821`): one `Arc<Mutex<rusqlite::Connection>>` for reads/writes plus a dedicated `Writer` thread (`writer.rs`, `WRITER_QUEUE=4096`, `BATCH_MAX=256`) fed by a bounded `mpsc` batching `Usage`/`Attempt`/`CacheHit`/`CacheExpire`/`Flush` ops; `db()` runs calls on `spawn_blocking` (`store.rs` `db`). AES-256-GCM `Cipher` for credentials. Schema in `migrations.rs` (forward-only, ~40 tables) |
| `rrouter-translate` | `parse_request`/`build_request`/`parse_response`/`build_response` and `StreamDecoder`/`StreamEncoder` per dialect (`translate/src/lib.rs:25-172`); adapters `openai_chat.rs`, `anthropic.rs`, `responses.rs`, `google_cca.rs`, `qoder.rs`; native search adapters; `MAX_STREAM_SLOTS=128` cap in `slot_index` and dense local slots in the decoders' `call_slot` (`lib.rs:196-214`) |
| `rrouter-router` | `Planner::plan_with_capacity` (`planner.rs:401`), `Strategy` = priority/weighted/least_latency/cheapest (`planner.rs:242`), `Candidate`, `Dispatcher::run` (`dispatch.rs:135`), `Dispatcher::run_streaming` (`stream_dispatch.rs:53`) returning `(Candidate, ByteStream, StreamVerdict)`, `peek_first_frame`/`with_idle_timeout`/`PEEK_LIMIT` (`stream_dispatch.rs`), `Breaker`, `FreeRotation` |
| `rrouter-gateway` | HTTP surface (`lib.rs:72` `app()`), lifecycle and accounting (`proxy.rs`), config/reload (`config.rs`, `state.rs`), sessions (`auth.rs`), metrics (`metrics.rs`), tracing/OTLP (`telemetry.rs`), redaction (`redaction.rs`), guardrails, webhooks, egress pool, free mode, probes, model registry |
| `rrouter-rtk` | Inbound tool-result compression (`compress_source`) |
| `rrouter-caveman` | Terse-output instruction injected into the inbound system prompt (`inject`) |
| `rrouter-ui` | Vite dashboard embedded under `/app/` |

### 1.2 Request lifecycle

```mermaid
flowchart TD
  subgraph edge["Edge (axum)"]
    A["POST /v1/chat/completions · /v1/messages · /v1/responses<br/>lib.rs app()"] --> B["RequestTrace::new + try_slot()<br/>proxy()"]
    B --> C["body read: to_bytes(64 MiB)<br/>proxy()"]
    C --> D["handle()"]
  end
  subgraph gate["Gate"]
    D --> E["authenticate → store.verify_api_key<br/>state.rs authenticate"]
    E --> F["serde → parse_request → mapped_model<br/>prompt cap · PII redact · provider_policy"]
    F --> G["admit_or_explain: budget_hold + RPM/TPM/USD<br/>proxy.rs admit_or_explain"]
    G --> H["RTK compress · caveman inject"]
    H --> I["planner.plan_with_capacity"]
    I --> J{"exact / semantic cache hit?"}
  end
  subgraph send["Dispatcher"]
    J -->|miss| K["run / run_streaming<br/>claim → attempt → retry/backoff → breaker → hedge"]
    K --> L["Attempt::attempt_response → post_with_fallback"]
    L --> M["upstream account"]
  end
  subgraph answer["Answer"]
    M -->|JSON| N["read_capped → parse_response → guard_output → record_once"]
    M -->|SSE| O["peek first meaningful frame (commit gate)<br/>Wire: decode → guardrail/redact → encode"]
    O --> P["ResponseStream::commit once → record_once → Writer"]
  end
  N --> Q["usage + attempts rows (SQLite WAL)"]
  P --> Q
  O --> R["x-request-id / x-trace-id / rate headers"]
```

1. **Accept.** `app()` (`lib.rs:72`) wires `/v1/chat/completions`, `/v1/messages`,
   `/v1/responses` to `proxy::proxy()` (`lib.rs:361-363`), embeddings/special/passthrough
   to their own entrypoints, and applies `cors` and `headers::harden`.
2. **Permit and body.** `proxy()` creates `RequestTrace` (W3C `traceparent` continuation,
   `telemetry::start`), takes a concurrency permit via `state.try_slot()` (`state.rs:311`;
   unlimited when `max_concurrency=0`, still the default in `config.rs` `usize_var(..., 0)`),
   then reads the whole body with `axum::body::to_bytes(_, MAX_BODY_BYTES = 64 MiB)`
   (`proxy.rs:34`). Permit and body precede authentication (F5, **open**).
3. **Authenticate.** `handle()` → `trace.authenticate` → `AppState::authenticate`
   (`state.rs:386`): `store.verify_api_key`, scope/expiry/playground checks. The dashboard
   side is `auth.rs` (JWT session cookie, CSRF header, argon2id, roles
   admin/member/viewer) with `require_admin`/`require_reader`/`require_team_admin` route
   layers and a loopback-or-`allow_remote_admin` rule (`main.rs:605`).
4. **Normalize.** `serde_json::from_slice` → `rrouter_translate::parse_request` →
   `state.mapped_model` → prompt-size cap → optional PII redaction
   (`redaction::redact_json_body`) → `provider_policy` from body and headers.
5. **Admit.** `admit_or_explain` (`proxy.rs:482`): `budget_hold` takes sorted budget locks
   (`state.rs:525`), `state.admit` enforces RPM/TPM, budgets, allowlists, expiry.
6. **Transform.** RTK `compress_source` and caveman `inject` rewrite the body and re-parse
   the canonical request.
7. **Plan.** `combo_rotation` → `Planner::plan_with_capacity` (`planner.rs:401`): reads
   connections, aliases, disabled models, provider profiles, capacity hints from the store,
   applies team scope, free-mode targets, subscription reserve, canary, strategy, caller
   allowlist; returns an ordered `Plan` of `Candidate`s with dialects.
8. **Cache.** Exact via `store.cache_get`; semantic via an embedding round trip,
   `semantic_cache_scan` and cosine in the handler.
9. **Dispatch.** `Dispatcher::run` or `run_streaming`: `attempt_order` → `next_claim`
   (breaker ticket) → `Attempt::attempt_response`/`open_stream` → `post_with_fallback`;
   retry with `RetryPolicy` backoff then fail over; optional `run_hedged` (one extra send);
   capped by `max_attempts` (default 4, `config.rs:26`) and a deadline derived from
   `request_timeout_secs` (`RetryPolicy::deadline`, `dispatch.rs`), enforced per attempt by
   `bounded(deadline, …)` — **landed** (F6 deadline part).
10. **Answer.** Non-stream: `read_capped` → `parse_response` → `guard_output` →
    `record_once`. Stream: `stream_response` builds `Wire` (decoder → guardrail/redactor →
    encoder) inside `ResponseStream`, which commits the usage row exactly once in `commit()`
    or `Drop`. `settle_verdict` maps a reassembled result onto the `StreamVerdict` the
    dispatcher's `Committed` reads for the breaker.
11. **Account.** `record_once` updates in-memory key/rotation counters and builds a
    `UsageRecord`; `spawn_record` computes `cost_micros` from the model registry in a
    spawned task and writes the row through `store.record_usage` → `Writer` into `usage`.
    Every upstream send also yields an `attempts` row (`AttemptAbort::drop`,
    `spawn_attempt`).

### 1.3 Stream path

- **Commit gate (landed, F3).** `open_stream_inner` now wraps the upstream stream in
  `rrouter_router::peek_first_frame(raw, PEEK_LIMIT = 64 KiB, first_byte_timeout,
  first_frame_commits)`: a text/reasoning delta, tool-call start/args, opaque item or done
  commits; `Start` alone does not. An error or EOF before a meaningful frame returns `Err`,
  so the dispatcher retries or fails over, and the buffered head is replayed in front of the
  rest. An HTML content type is rejected as a 502 `Error::Upstream`.
- **Timeouts (landed, F6).** `stream_timeouts` reads `stream_first_byte_timeout_secs`
  (default 60) and `stream_idle_timeout_secs` (default 120); `with_idle_timeout` wraps the
  committed stream; `post_with_fallback` no longer applies `request_timeout` when
  `upstream_stream`, so a long legitimate stream is not cut at 600 s.
- **Wire.** Decodes each chunk into `StreamEvent`s, applies guardrails and
  `StreamRedactor`, encodes for the inbound dialect, and records the verdict
  (`verdict.ok()` / `verdict.fail(status, retry_after)`). Decoder errors become
  `close_with_error` + `terminal_error`.
- **Breaker (landed, F4).** `Committed::settle` reads the `StreamVerdict` and calls
  `record_failure_for` or `record_success_for_ticket`; the latter is epoch-checked in
  `breaker.rs` (`record_success_for_ticket`), so a stale success cannot close a newer open
  episode.
- **Back-pressure** stays pull-based: `Wire` polls upstream only when axum polls the body,
  and the concurrency permit travels with the streamed body (`PendingRecord._permit`).
- **Still open here:** `SseCodec` has no frame cap and rescans from offset 0 (F13); a stream
  ended by the client records `200` for the streaming path unless a failure was observed
  (F8); `AttemptAbort` cannot distinguish a hedged loser from a disconnect (F15).

### 1.4 Store

`Store` (`store.rs:821`) is one SQLite connection under a `std::sync::Mutex` (WAL,
`synchronous=NORMAL`, `busy_timeout=5s`, `configure`) plus the `Writer` thread. Store calls
now run through `db()` on `spawn_blocking` (`store.rs` `db`), so a slow statement no longer
parks the reactor, but every call still serializes on the connection mutex. Usage/attempt
writes are off the response path and batched; reads before the first upstream byte (key
verification, aliases, combos, planner inputs, cache) are on it. Retention uses
`prune_chunked` (chunked `DELETE`), and backup opens a read-only connection for
`VACUUM INTO` (`backup_blocking`) — **landed** (F10 partial). Still open: no reader pool,
hot-path reads uncached, writer rejection not surfaced as a metric.

### 1.5 Config and reload

`Config` is parsed once from env plus an optional JSON file and published as an `Arc`
snapshot (`ConfigSnapshot`), so a request sees one consistent config. `apply_reload`
(`state.rs:336`) applies the reloadable set (`config.rs`: `max_concurrency`,
`request_timeout_secs`, `stream_first_byte_timeout_secs`, `stream_idle_timeout_secs`,
`max_response_bytes`, `max_error_body_bytes`, `require_api_key`, `strategy`, retention),
logs `restart_required`/`rejected` for the rest, and `sync_subsystems` (`state.rs:378`)
currently only swaps the concurrency `Semaphore`. The `Dispatcher` is built once at startup
(`state::dispatcher`, `state.rs:105`) from `max_attempts`, `retry_*`, `hedge_ms` and
`budget = request_timeout_secs`; a reload changes `request_timeout_secs` without changing
the dispatcher's budget (F11, **open**). Reloading `max_concurrency` swaps only the
semaphore, so in-flight permits from the old semaphore are not counted for a moment.

### 1.6 Background jobs

| Job | Spawn | Purpose |
| --- | --- | --- |
| retention sweep | `state.spawn_retention` (`state.rs:165`) | prunes usage/compression/attempts/captures/audit/logs/cache/sessions; hosts backup |
| config reload | `main::spawn_config_reload` (`main.rs:418`) | SIGHUP re-read of the reloadable set |
| model sync | `lib::spawn_model_sync` → `models_registry::spawn_daily_sync` | provider model lists and metadata |
| free catalog sync | `lib::spawn_free_catalog_sync` → `free_mode::spawn_catalog_sync` | OpenRouter/OpenCode free-model catalogs |
| provider usage refresh | `lib::spawn_provider_usage` → `provider_usage::spawn_refresh` | capacity hints for the planner |
| quota ping | `lib::spawn_quota_ping` → `quota_ping::spawn` | subscription window sampling |
| egress health | `state.spawn_egress_health(5s)` (`egress.rs`) | outbound relay pool health/quarantine |
| webhooks | `webhooks::spawn` (`main.rs:638`) | leased outbox, HMAC, retries, dead-lettering |
| updates | `updates::spawn_daily` | release check |
| orphan sweeps | `routes::evals::sweep_orphan_runs`, `routes::probes::sweep_orphan_runs` | recover interrupted runs |

Shutdown: `serve_until_shutdown` (`main.rs:670`) waits up to `shutdown_grace_secs` (default
20) then returns and the runtime drops. `Store::drain` exists (`store.rs:900`) but no
shutdown path calls it and no task tracker joins spawned record tasks (F11, **open**).

### 1.7 Observability, security, compatibility

- **Metrics**: in-process Prometheus registry, rendered by `metrics::render`, served at
  `/metrics` behind `require_admin` (`lib.rs:348`): requests by provider/model/status,
  duration histogram, attempts, `rrouter_breaker_open`, cache/guardrail/PII/RTK/caveman
  counters, model-sync gauges, cardinality caps. Missing: in-flight gauge, TTFT histogram,
  retry/failover reason counters, stream-truncation counter, writer queue/rejection gauge.
- **Tracing**: W3C context parse/continue, request and attempt spans, `traceparent`
  injected upstream, OTLP/HTTP behind the `otel` feature. Access log per request
  (`access_line`). Durable record: `usage`, `attempts`, `audit_events`, `events_outbox`.
- **Security**: AES-256-GCM credentials at rest, API keys verified by hash, `headers::harden`
  (nosniff, DENY, referrer, permissions, CSP for HTML), explicit CORS origins, admin
  token/CSRF/loopback gates, capture redaction of authorization/x-api-key/cookie, stream PII
  redaction with a bounded carry. `base_url_override` is validated only against placeholder
  hosts (`base_url.rs`); no private-IP/scheme guard (SSRF surface).
- **Compatibility**: per-provider data (`ProviderSpec`: URLs per capability, dialect, auth
  style, headers, max-token key, passthrough headers) plus per-dialect adapters and a
  same-dialect request shortcut. Streams are always decoded and re-encoded; provider fields
  outside the canonical model are carried as `StreamEvent::OpaqueItem` (landed, F7 partial:
  Anthropic `signature_delta` and unknown blocks survive), but opaque items are not yet
  guaranteed across every dialect pair.

### 1.8 Round-1 landing status (audit findings)

| Finding | Status in the working tree | Where |
| --- | --- | --- |
| F1 truncated/failed streams as clean stops | **landed** | decoder `finish()` returns `truncated()`; error payloads and `response.failed` -> `stream_error`; `settle_verdict` |
| F2 unbounded index allocation | **landed** | `translate/src/lib.rs` `slot_index`/`MAX_STREAM_SLOTS=128`, dense `CallSlot` |
| F3 commit at headers | **landed** | `open_stream_inner` + `peek_first_frame`/`first_frame_commits` |
| F4 breaker success on failed streams, stale epoch | **landed for requests** | `StreamVerdict` threaded through `Wire`, epoch-matched `record_success_ticket`; residual: the free-mode probe path still calls the unconditional `record_success_for` (`free_mode.rs`), which closes an `Open` breaker without a half-open probe |
| F5 pre-auth body/permit, no read timeout, unlimited default | **open** | `proxy()` order unchanged, `MAX_BODY_BYTES=64 MiB`, `max_concurrency` default 0 |
| F6 first-byte/idle timeout, deadline vs retry budget | **landed** (timeouts, per-attempt deadline); retry budget vs reload **open** | `stream_timeouts`, `with_idle_timeout`, `bounded` |
| F7 signatures/opaque blocks dropped | **landed** | `StreamEvent::OpaqueItem`, `signature_delta` in `anthropic.rs` |
| F8 disconnect writes no usage row | **open** | no `RequestGuard` |
| F9 unbounded reads, HTML-200, empty-arg tool calls | **landed** | `read_capped`/`read_truncated` on every success and error body including the JSON-typed reply to a stream request (`open_stream_inner`), HTML 502, empty args -> `{}` |
| F10 SQLite on workers, inline cache, unbounded prune | **partial** | `Writer`, `db()`/`spawn_blocking`, `prune_chunked`, read-only backup; no reader pool |
| F11 shutdown drops usage, reload budget mismatch | **open** | no drain/tracker at shutdown |
| F12 indexless parallel tool calls collapse | **landed** | `call_slot` allocates on id change |
| F13 SSE framer unbounded/quadratic | **open** | `sse.rs` has no frame cap; `a_single_huge_frame_is_capped` passes only because `peek_first_frame` rejects at `PEEK_LIMIT` before the framer sees it, so a huge frame *after* commit is still unbounded — do not read that pin as F13 done |
| F14 replay of billable work, weak `Retry-After` | **open** | `RetryPolicy::delay` clamps `Retry-After` to `retry.max`; the three `retry_after_*` chaos pins are still `#[ignore]` and fail: a rate-limited caller gets no `Retry-After` at all |
| F15 misc (rounding, indistinct 499) | **open** | — |

---

## 2. Production target

Keep one binary and one SQLite file as the default deployment; add explicit seams so
Postgres and multi-node can arrive without rewriting the request path.

```mermaid
flowchart LR
  subgraph edge["Edge"]
    L["accept → auth → bounded, timed body"] --> AD["admission: key/team/budget + pre-auth shed"]
  end
  subgraph engine["Engine"]
    AD --> TR["translate: request + stream adapters, opaque passthrough"]
    TR --> PL["plan: strategy · health · reserve · context fit · request prefs"]
    PL --> DI["dispatch: error-class policy · deadline · first-byte/idle · hedge"]
    DI --> CM["commit gate: first meaningful event"]
    CM --> WF["Wire: decode · guardrail · redact · encode"]
  end
  subgraph data["Data plane"]
    WF --> AC["accounting: one usage row + attempt rows"]
    AC --> WR["bounded writer batch"]
    WR --> DB[("SQLite WAL — default")]
    WR -.->|"seam: clustered-only backend"| PG[("Postgres")]
  end
  subgraph jobs["Control plane"]
    H["health probes + rolling error rate"] --> PL
    RT["retention · backup · vacuum on own connection"] --> DB
    CFG["config snapshot + reload epoch"] --> DI
  end
  subgraph out["Observability"]
    AC --> M["/metrics: in-flight · TTFT · retry class · queue depth"]
    AC --> O["OTLP spans + request/attempt trail"]
  end
```

### 2.1 Fault tolerance

| Change | Fixes | State / mechanism |
| --- | --- | --- |
| Decoder terminal semantics; error payload, `response.failed` and truncation become errors | F1 | **landed** — keep and test chunk-boundary invariant |
| Dense index mapping with a 128-slot cap shared by all decoders | F2, F12 | **landed** — extend to a per-response *distinct call* cap independent of index |
| Commit gate on the first meaningful decoded event, bounded by bytes and first-byte timeout | F3 | **landed** — add the "error after 200 before first byte fails over" chaos test |
| One stream verdict set by `Wire`, read by `Committed`; epoch-matched breaker success | F4 | **landed** — cover with the breaker proptest; route the free-mode probe success through a ticket too, so a probe cannot close an `Open` breaker unconditionally |
| Bounded success/error reads (including a JSON-typed reply to a stream request), HTML-200 rejection, empty-argument tool calls default to `{}` | F9 | **landed** — covered by the `gzip_bomb`, `huge_body`, `huge_error_body`, `html_ok` and `json-on-stream` chaos pins |
| `RequestGuard` on `Drop` writes a 499 usage row for a non-streaming client disconnect; streaming disconnect records 499 plus estimated output | F8 | **open** — `AtomicBool recorded` set by `record_once`/`fail_at` |
| Panic isolation: a `CatchPanicLayer` turns a handler panic into a 500 with a usage row instead of a killed connection with no record (no catch-panic layer exists today, `grep CatchPanicLayer` over `crates/` is empty; reqwest is built with `gzip`, so a decompression bomb is now capped by `read_capped` but still costs CPU) | F2, F9 | **open** |
| Tracked accounting tasks drained at shutdown (`Store::drain` called after the server stops) | F11 | **open** |

### 2.2 Retries and backoff

| Change | Fixes | State |
| --- | --- | --- |
| First-byte and idle timeouts wired (connect timeout already existed on the reqwest client); no whole-request timeout on a committed stream; each attempt runs inside `bounded(deadline, …)` | F6 | **landed** — the deadline is the absolute retry budget, so an attempt is cut at the remaining budget; keep a test that a `request_timeout_secs=2, max_attempts=4` stall finishes near 2 s |
| Error-class policy per provider/combo: terminal (400 context, 422 content policy, misconfig), retry-same (429, pre-commit reset), failover-only (401/403/404, metered account), and a "replay may double-bill" class not retried after body acceptance unless allowed | F14, gap #11 | **open** — `is_retryable_upstream` is still the only decision |
| `Retry-After` reaches the client on a 429/402 answer, and one above `retry.max` opens the breaker for at least the header duration instead of retrying after 5 s; account-scoped 429 strikes the connection, not one model | F14 | **open** — `RetryPolicy::delay` clamps to `self.max`, and the three `retry_after_*` chaos pins (seconds, HTTP-date, above-a-day) still fail because no header is emitted |
| Deterministic, seedable jitter | F14 | **open** — `clock_fraction` reads `SystemTime` |
| Context-window pre-check and fallback to a larger-window candidate | gap #10 | **open** — planner filter + error class |

### 2.3 Observability

| Change | Fixes | State |
| --- | --- | --- |
| Gauges: in-flight requests, open streams, writer queue depth/rejections; counters: retry reason, failover reason, stream truncation, malformed frame, breaker transition | F4, F10, F13, F14 | **open** |
| TTFT and upstream-latency histograms separate from total latency; attempts labelled by outcome class | F6, F14 | **open** |
| Status vocabulary that never lies: 200 only for a complete answer; truncation, abort and disconnect carry a distinct status and terminal reason | F1, F8 | partial — non-stream fixed, streaming disconnect still 200 |
| Every request has one span and a complete attempt trail including disconnect/truncation, and the trail survives shutdown | F11 | **open** (drain) |
| Operator events: provider-down, breaker-trip, budget threshold via `events_outbox` webhooks | gap #24 | **open** |

### 2.4 Security

| Change | Fixes | State |
| --- | --- | --- |
| Authenticate before body read and before taking the concurrency permit; small pre-auth budget; finite default concurrency | F5 | **open** |
| Header and body read timeouts at the edge; per-route body caps (8-16 MiB default) | F5 | **open** |
| Frame cap and scan offset in `SseCodec` | F13 | **open** — the huge-frame pin passes via `PEEK_LIMIT`, not a framer cap |
| SSRF guard on `base_url_override`: https-only default, refuse loopback/link-local/private unless opted in, resolve-and-pin | SSRF item | **open** |
| Bounded redaction carry | F15 | **open** |
| Prompt-injection boundary: RTK/caveman rewrite content but never act on instructions found in tool results; document and test | gap #5 | **open** (ADR) |
| Retention/ZDR metadata per provider (landed as a static table in `rrouter-router/src/capabilities.rs`, applied by `policy_reason`) plus a per-key "ZDR only" restriction (open) | gap #22 | partial |

### 2.5 Scalability

Envelope today: one process, one SQLite writer connection, in-memory counters, breaker,
free rotation and semaphore. Throughput is bounded by the single write connection and WAL
checkpointing, the serialized hot-path reads, per-stream CPU (decode/encode/redaction), and
upstream/egress connections.

| Change | Fixes | State |
| --- | --- | --- |
| Read pool of WAL read-only connections for hot-path reads; short-TTL cache for key/alias/combo lookups invalidated by the admin API | F10 | **open** |
| Maintenance connection for prune/vacuum/optimize, never during a request | F10 | partial — chunked prune and read-only backup landed |
| Writer rejection surfaced as a metric and counted, never silently dropped | F10 | **open** |
| Per-request memory bounds: body, frame, index (landed), success/error body (landed), redactor carry, capture buffer | F2, F5, F9, F13, F15 | partial |
| Finite default concurrency with explicit "unlimited" opt-out; queue-free 503 with `Retry-After` | F5 | **open** |
| Seams now, cluster later: `RateLimiter`, `BreakerStore`, `BudgetStore`, `Rotation` behind interfaces so a shared backend can replace in-memory state | gap #29 | **open** |
| Postgres/cluster trigger, explicit: a second gateway instance, shared DB across processes, sustained writes near the SQLite writer ceiling, HA without restart, multi-region, or shared rate-limit/budget enforcement. Below that, one node + SQLite is the supported deployment | gap #29 | decision in the clustering ADR |
| Cross-node semantics: affinity routing by session/prompt-cache key; breaker/cooldown state either shared or per-node with documented blast radius; sticky free rotation | gap #13 | **open** |

### 2.6 Provider compatibility layer

A provider is data (capabilities + dialect + endpoints); the engine promises a fixed set of
invariants across every dialect pair.

| Change | Fixes | State |
| --- | --- | --- |
| Capability record per provider/model (context, max output, tools, reasoning, vision, cache, retention/ZDR, pricing mode) used by the planner | gaps #10, #22 | **open** |
| Opaque passthrough across every pair: reasoning signature and unknown blocks encode back out; same-dialect raw fast path when no guardrail/redaction is active | F7 | partial — decoder/`OpaqueItem` landed; raw path open |
| Tool-call canonicalization: dense indices, id-change allocation, `{}` for empty arguments, round-trip stability | F2, F9, F12 | **landed**; add the round-trip proptest |
| Per-request provider preferences: body `provider: {order, only, ignore, allow_fallbacks, data_collection, zdr, quantizations, max_price, require_parameters}` and `x-rrouter-provider-*` headers, applied as planner filters and ordering (`rrouter-router/src/policy.rs`, `planner.rs::policy_reason`) | gap #8 | **landed**, except `sort`: the field is silently ignored (`ProviderPolicy` has no `sort` member, `policy.rs::from_body` reads only the listed keys) |
| Request-level `models: [...]` chain and per-key default chain | gap #9 | **open** — `models` is read only for free-mode routing (`planner.rs` `knobs.models`), not from the request |
| Per-key "ZDR only" restriction persisted on the key | part of gap #22 | **open** — the filter exists per request (`policy.zdr`), not per key |
| Native Ollama provider (discovery, `num_ctx`, keep-alive) plus an Ollama-API facade (`/api/chat`, `/api/tags`) | gap #18 | **open** |
| Subscription OAuth breadth and window-aware routing order | gaps #19, #7 | **open** |
| Dialect-pair contract matrix in CI | gap #15 | **open** (VERIFICATION.md) |

### 2.7 Graceful degradation ladder

Each level is explicit, tested and observable; nothing degrades silently.

| Level | Trigger | Behaviour | Never disabled |
| --- | --- | --- | --- |
| L0 normal | — | full pipeline | — |
| L1 candidate shed | breaker open, cooldown, reserve, missing capability/context fit | skip candidate, keep planning; reason on the attempt trail | — |
| L2 failover | retryable failure before commit, cache miss with no healthy first candidate | next candidate, combo member, free-mode target (`try_free_fallback`) | — |
| L3 diversion | key/team budget or RPM exhausted, upstream 429/402 or every candidate cooling down | free-mode fallback already exists (`try_free_fallback` + `free_fallback_reason`, sets `x-rrouter-fallback: free` and a reason); still open: a paid cheaper-model diversion and an operator-configured diversion target (gap #17) | accounting, auth |
| L4 shed | concurrency full, pre-auth flood, writer saturated | concurrency full already answers 503 + `Retry-After: 1` in the caller's dialect (`lib.rs::overloaded_response`); open: a shedding order for optional work (semantic cache, model sync, probes, evals) and a writer-saturation signal to trigger it | usage accounting, auth |
| L5 store-degraded | store slow/unavailable | serve without cache/semantic; accounting stays queued in the bounded writer; if the writer is full, fail closed with a counted rejection rather than lose rows | auth |
| L6 drain | SIGTERM | stop accepting, finish within grace, drain writer, exit; forced cuts still get a 499 row | accounting |

### 2.8 Invariants the engine must hold

| # | Invariant | Enforcement point | State |
| --- | --- | --- | --- |
| I1 | Exactly one `usage` row per authenticated request, written exactly once, including failures, aborts and shutdown cuts | `ResponseStream::commit`/`Drop`, `record_once`, `RequestTrace::fail_at`, shutdown drain | partial (F8, F11) |
| I2 | No client byte before the commit decision; after it, a failure is a well-formed terminal error frame in the client dialect carrying a reason | commit gate in `open_stream_inner`, `Wire::close_with_error` | **holds** (F1, F3 landed) |
| I3 | Memory per request is bounded: body, SSE frame, tool-call/block count, success body, error body, redactor carry, capture buffer | `MAX_BODY_BYTES`, `slot_index`, `read_capped`/`read_truncated`, redaction carry; **missing**: `SseCodec` frame cap (F13), redactor carry cap (F15) | partial |
| I4 | One `attempts` row per upstream send with one verdict; hedged loser and client disconnect distinguishable | `AttemptAbort`, `spawn_attempt` | partial (F15) |
| I5 | Breaker transitions only from observed verdicts, epoch-matched; a stale success never closes a newer open episode | `StreamVerdict`, `Committed::settle`, `record_success_ticket`; **exception**: free-mode probe success uses the unconditional `record_success_for` | partial |
| I6 | No attempt starts and no backoff sleep runs past the whole-request deadline | `RetryPolicy::deadline`, `bounded`, `within_budget` | **holds** |
| I7 | Store work never blocks a runtime worker; the writer queue is bounded and every rejection is counted | `db()`/`spawn_blocking`, `Writer`, `writer_rejected` | partial (metric missing) |
| I8 | Credentials and PII never reach logs, captures or metric labels | `capture_request`, redaction, `metrics::label` | **holds**; guard with tests |
| I9 | Back-pressure is pull-based: nothing buffers unbounded between upstream and client | `Wire`, `ResponseStream` | **holds**; F13 cap still needed |
| I10 | One config snapshot per request; a reload is atomic and every rejected field is logged | `ConfigSnapshot`, `apply_reload` | partial (F11 budget) |
| I11 | Shutdown drains accounting before exit; forced cuts are recorded | `serve_until_shutdown` + `Store::drain` | **open** |
| I12 | Every upstream failure maps deterministically to a status, a retry class and a failover decision, one test per class | `Error` classification + retry policy | **open** (F14) |

### 2.9 Mapping summary

| Requirement | Findings | Gaps | Plan slices |
| --- | --- | --- | --- |
| Fault tolerance | F1, F2, F3, F4, F8, F9, F11, F12 | #15 | R1.translate, R1.dispatch, R1.edge |
| Retries/backoff | F6, F14, F9 | #11, #10 | R1.dispatch, R2.1/2.4 |
| Observability | F4, F8, F10, F11, F13 | #24, #25 | R1.edge, R1.store, R2.6 |
| Security | F5, F13, F15 | #5, #22 | R1.edge, R1.translate, R3 |
| Scalability | F10, F13, F5 | #29, #13 | R1.store, deferred clustering |
| Provider compatibility | F2, F7, F9, F12 | #8, #9, #10, #18, #19 | R1.translate, R2, R3 |
| Graceful degradation | F3, F4, F8, F11 | #17, #15 | R1.dispatch, R1.edge, R2.7 |

### 2.10 Sequencing and open decisions

1. **Close the accounting gap** (I1, I11): `RequestGuard` + tracked record tasks + drain.
   Everything a production operator measures depends on this being true.
2. **Bounds and edge hardening** (I3, F5, F13): auth-before-body, body/header timeouts,
   finite default concurrency, SSE frame cap. Small, self-contained, largest blast radius.
3. **Retry semantics** (I12, F14): error classes, `Retry-After` above the cap, seeded jitter,
   replay policy for billable work.
4. **Store lane** (I7): read pool, hot-path caching, writer rejection metric, maintenance
   connection; gated by the soak invariants.
5. **Compatibility features** (gap #8, #9, #18, #19) after the invariants hold; they are
   additive and each is testable on its own.

Open decisions (not blocking round 1):

- **Cluster seam**: introduce trait boundaries now vs a full abstraction. Recommendation:
  traits only where a second implementation is plausible (`RateLimiter`, `Budget`,
  `BreakerStore`); keep SQL inside `Store`.
- **Same-dialect raw passthrough**: fixes F7 broadly but bypasses guardrails/redaction.
  Recommendation: enable only when inbound == upstream dialect and no guardrail or redaction
  is active, with accounting still run through the canonical path.
- **L5 policy**: fail closed when the writer is full vs serve and count the loss. The "one
  usage row" promise argues for fail-closed; confirm before implementing.
