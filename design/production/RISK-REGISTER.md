# Production risk register

Status: living document, round 1. Owner: p-risk. Review: every release and at each round boundary.

This register is the named-risk half of the production plan. It does not restate the audit; it
turns each audited defect and each external dependency into a decision the team must either fix,
detect, or accept in writing. The engine table's `Residual / next step` column names what the
round-1 join left and which slice finishes it; `R1.*` from [PLAN.md](PLAN.md), `F*` from
[core-robustness-audit.md](core-robustness-audit.md), `G*` from
[competitor-gap-analysis.md](competitor-gap-analysis.md) (gap row number).

Snapshot and method. Every "today" claim below was read in the tree at `v0.41.0` (`bdafad4`)
plus the round-1 work now landed on top of it; file:symbol citations are the proof. Where the
audit already verified a mechanism, the finding (`F#`) is cited instead of duplicating lines.
Docs (`docs/ROADMAP.md`, `CHANGELOG.md`) are claims, never evidence. The engine table carries a
`Status` column from the round-1 join: `landed` / `partial` / `open`, each with the residual that
remains. Every `landed` and `open` state below was re-verified in the tree at the join, not copied
from a worker report.

## Scoring

Likelihood and impact are 1–5. Score = L × I. Bands: **≥15 critical**, 9–14 high, 5–8 medium,
≤4 low. A critical risk cannot ship to a production release unless its row carries an explicit
acceptance with an owner and a re-review date.

- Likelihood: 1 theoretical, 2 rare, 3 plausible within a year, 4 expected within a quarter,
  5 already happening.
- Impact: 1 cosmetic, 2 one user degraded, 3 many users degraded or a support burden,
  4 wrong money/data or a security boundary weakened, 5 process death, credential loss, or
  silent wrong answers at scale.

## Top risks

Ranked by score, then by what round 1 actually left open. A landed engine risk stays here only
if its detection signal is still unshipped, which is every one of them at the join.

| Rank | ID | Risk | Score | Status | Retired by |
|---|---|---|---|---|---|
| 1 | E-1 | Truncated or failed upstream streams reach clients as successful completions | 20 | landed | R1.translate (F1) |
| 2 | P-1 | Provider wire changes break translation with no contract test to catch it | 20 | open | MAINTENANCE §provider contracts |
| 3 | E-5 | Unauthenticated slow bodies hold permits and 64 MiB each; default cap is off | 16 | **open** | R1.edge (F5) |
| 4 | E-14 | Retries replay billable generations; `Retry-After` capped at 5 s | 16 | **open** | R1.dispatch (F14) |
| 5 | E-4 | Breaker success is still unconditionally recorded by the free-mode probe | 16 | partial | R1b (F4 residual) |
| 6 | E-10 | SQLite has no read pool or writer-rejection metric; hot reads still serialise | 16 | partial | R1b (F10 residual) |
| 7 | S-4 | Tool results and provider text can manipulate an agent; the gateway has no injection defence | 16 | accepted, detection only | A-5 |
| 8 | D-1 | Chasing competitor parity before core robustness ships | 16 | open | PLAN round order |
| 9 | E-3 | 200-then-error streams were never failed over | 16 | landed | R1.dispatch (F3) |
| 10 | E-6 | No first-byte/idle timeout; retry budget not clamped per attempt | 16 | landed | R1.dispatch (F6) |
| 11 | E-8 | Non-streaming client disconnect writes no usage row | 12 | **open** | R1.edge (F8) |
| 12 | E-13 | SSE framer has no frame cap and rescans from offset 0 | 12 | **open** | R1b (F13) |

## Engine risks

Source: audit `F1`–`F15`, plus the round-1 landing report in
[ARCHITECTURE.md §2](ARCHITECTURE.md). Owner column is the crate/area, not a person.

**Status is the round-1 join state of the *fix*, not of the risk.** `landed` means the mechanism
is in the tree and a proof covers it (`#40`, `#56`, `#57`, `#63`); the risk stays in the register
because it can regress and because its detection signal is still unshipped. `partial` names the
exact residual. `open` is round 1b. Scores keep the inherent L × I of the unmitigated risk; the
status column is what says whether it is still exposed.

| ID | Risk (cause → effect) | L | I | Score | Status | Residual / next step | Owner | Detection signal | Ref |
|---|---|---|---|---|---|---|---|---|---|
| E-1 | Decoders turn EOF into `Done`; missing `[DONE]`/`finish_reason` and cut tool arguments look like a clean stop → agents act on half-written tool calls; usage says 200 | 4 | 5 | 20 | **landed** | Terminal frame required; truncation and in-band error payloads become `Error::Transport`/`Upstream`. Proptest truncates at every offset; 4 chaos pins green | translate | `attempts_total{status}` vs client-visible terminal; agent-reported malformed tool JSON | F1 |
| E-2 | Upstream `index` sizes a `Vec` via `resize_with` → one frame aborts the process (allocation failure is `abort`, not panic) | 3 | 5 | 15 | **landed** | `MAX_STREAM_SLOTS=128`, dense mapping, no `resize` on an upstream index; counting-allocator test asserts <256 KiB. Extend to a per-response distinct-call cap independent of index | translate | RSS spike from one request; `decode_*` fuzz targets; abort with no usage row | F2 |
| E-3 | Stream commits at 200 headers, not first decoded event → 200+`event: error` is delivered instead of failing over | 4 | 4 | 16 | **landed** | `peek_first_frame` commits on the first meaningful event; `PEEK_LIMIT` 256 KiB; HTML and non-`choices` JSON on a stream are retryable 502. Chaos: `an_error_after_a_200_fails_over…` green | dispatch | fallback rate where upstream status was 2xx; attempt rows with 2xx and zero output tokens | F3 |
| E-4 | Breaker success is recorded on `Drop` by `Committed` and ignores epoch → a permanently 200-then-error account never trips; an old success closes a new open episode | 4 | 4 | 16 | **partial** | `StreamVerdict` + epoch-matched `record_success_ticket` landed. **Residual:** the free-mode probe still calls `record_success_for` unconditionally (`free_mode.rs`), so a probe can close an `Open` breaker — round 1b | dispatch | `rrouter_breaker_open` not rising during a known-bad account; state flapping without failures | F4 |
| E-5 | Body (64 MiB) and permit are taken before auth; no header/body read timeout; `max_concurrency` default 0 (unlimited) → unauthenticated slow-loris exhausts memory and permits | 4 | 4 | 16 | **open** | Verified unchanged: `proxy.rs:34` `MAX_BODY_BYTES = 64 MiB`; `proxy.rs:511` takes `try_slot()` and `:515` reads the body, both before `trace.authenticate` (`:1775`). Round 1b | edge | RSS with a `Content-Length: 67108864` trickle; 503 rate under load; permit wait time | F5 |
| E-6 | No idle/first-byte timeout; `request_timeout` covers the whole body (kills long reasoning streams) and each attempt can consume the full budget | 4 | 4 | 16 | **landed** | `stream_first_byte_timeout_secs` (60) + `stream_idle_timeout_secs` (120), no total timeout on a stream, every attempt inside `bounded(deadline)`. Chaos stall pins green (`#63`) | dispatch | request duration p99 vs stream duration; time-to-error on a stalled mock | F6 |
| E-7 | Streaming decoder drops `signature_delta` and opaque block kinds; encoder writes `signature: ""` → Anthropic rejects the next turn with 400 | 4 | 3 | 12 | **partial** | Decoder `OpaqueItem` + Anthropic re-emit landed; `reassemble` carries the signature (`#57`). **Residual:** the same-dialect raw fast path is still absent, so every stream pays decode/re-encode — round 1b | translate/edge | 400 rate on multi-turn thinking+tool traffic; missing `signature` in captured streams | F7 |
| E-8 | Non-streaming client disconnect writes no usage row and releases the budget hold without spend | 4 | 3 | 12 | **open** | Verified: the only `Drop` impls are `CaptureBody`, `AttemptAbort` (`proxy.rs:4204`, writes a 499 *attempt* row) and `ResponseStream`; `RequestTrace` has none, so `fail_at`/`record_once` never run for a dropped non-stream handler. Soak prints the abort delta as NOTE, not an invariant | edge | `sum(usage rows) != requests sent`; spend below provider invoice | F8 |
| E-9 | Unbounded success/error body reads (gzip-amplified), HTML-200 surfaced as 502 and counted a breaker success, empty tool arguments fail the request | 3 | 4 | 12 | **landed** | `read_capped` 32 MiB / `read_truncated` 64 KiB on every path including the JSON answer to a stream request (`#50`, `#57`); non-JSON 200 is a retryable 502; empty args → `{}`. Residual cost: a gzip bomb still burns CPU before the cap | dispatch | RSS under a gzip-bomb mock; 502 rate; `invalid JSON arguments` rate | F9 |
| E-10 | One SQLite connection behind a `std::sync::Mutex`, synchronous calls on tokio workers, unbounded prune and `VACUUM INTO` under the same lock → every `/v1` request blocks during maintenance | 4 | 4 | 16 | **partial** | `spawn_blocking` for all SQL, bounded batched writer (`writer.rs`, queue 4096, 256/transaction), chunked prune, `VACUUM INTO` on its own connection (`#56`). **Residual:** no read-only WAL connection pool, no writer-rejection metric, no short-TTL key/alias cache — round 1b | store | p99 of a DB-free route during prune/backup; queue depth; `rejected` counter (unexposed) | F10 |
| E-11 | Shutdown drops spawned usage/attempt writes for the streams it cut; reload leaves the dispatcher's retry budget stale and swaps the semaphore under in-flight permits | 3 | 3 | 9 | **open** | Verified: `Store::drain` exists (`store.rs:902` → `writer.drain`), but its only caller is `cache_entries` (`store.rs:4183`); the shutdown path in `main.rs` never calls it. Reload budget mismatch unchanged. Round 1b | edge | usage rows missing for requests in the last grace period; budget vs timeout disagreement after SIGHUP | F11 |
| E-12 | Parallel tool calls without `index` collapse into one call (`get_weatherget_time`, concatenated arguments) | 3 | 3 | 9 | **landed** | A new `id` opens a new slot; name fragments replace after a different id; round-trip proptest added | translate | tool-parse failure rate; reassembly JSON errors | F12 |
| E-13 | SSE framer has no frame cap and rescans from offset 0 per chunk → O(n²) CPU and unbounded buffer | 3 | 4 | 12 | **open** | Verified: no `MAX_FRAME_BYTES` in `rrouter-core/src/sse.rs`. The huge-frame chaos pin passes only because `peek_first_frame` caps the *first* frame at 256 KiB; an unterminated frame further into a stream still grows the codec buffer unbounded, and the rescan is still O(n²). Round 1b (r1-chaos flagged the same gap in `#63`) | core | worker CPU with one large frame; memory growth without a terminator | F13 |
| E-14 | `Timeout`/`Transport` after the body was sent is retried on metered providers (no idempotency key); a `Retry-After: 120` becomes 5 s; account-level 429 walks models one by one | 4 | 4 | 16 | **open** | Verified: `error.rs:44-48` does set the `Retry-After` header when the error carries one, but the three chaos pins (`#63`, still `#[ignore]`) show the header is empty on the passthrough 429/503 path, and `RetryPolicy::delay` still clamps to `self.max`. Error-class policy and deterministic jitter also open | dispatch | up to 4× spend on one logical request; 429 storm across an account's models | F14 |
| E-15 | Small hygiene leaks: breaker maps never evicted; redactor carry O(n²); unbounded capture writes; no HTTP/2 upstream | 3 | 2 | 6 | **partial** | Redactor carry is bounded (`STREAM_CARRY_BYTES = 512`, `redaction.rs:120,156`) and per-model breaker locks are removed on demand (`breaker.rs:184,204`); the `entries` map still grows, capture writes are still spawn-per-event, HTTP/2 upstream is still off | router/edge | RSS drift over a soak; capture task count | F15 |
| E-16 | No panic isolation: a handler panic kills the connection with no response and no usage row, and there is no `CatchPanicLayer` anywhere in `crates/` | 3 | 3 | 9 | **open** | Add `CatchPanicLayer` (or a per-route equivalent) that answers 500 and records a usage row; a panic is also the only remaining way a single request removes a worker. Source: ARCHITECTURE §2.1, verified by grep | edge | requests with no usage row and no response; panic count in logs | ARCH §2.1 |

## Provider-side risks

External dependencies the code cannot remove, only observe and route around.

| ID | Risk (cause → effect) | L | I | Score | Owner | Mitigation | Detection signal | Ref |
|---|---|---|---|---|---|---|---|---|
| P-1 | A provider changes wire details (new field, renamed event, different error envelope) and translation silently degrades or 400s | 5 | 4 | 20 | translate | Recorded golden transcripts per provider/dialect replayed in CI; tolerance tests; same-dialect passthrough as the escape hatch; version-pinned fixtures | parse/translation error rate per provider; `Translation` errors in attempt rows; probe failure rate | F1, F12, G11 |
| P-2 | Subscription OAuth accounts are used through undocumented endpoints; a terms change or enforcement wave bans accounts and breaks the product's cheapest tier | 3 | 5 | 15 | auth/product | Per-provider terms review recorded as an ADR; user-facing warning on OAuth onboarding; no resale of credentials; disable a provider without a release; keep API-key paths fully supported | 401/403 spike per OAuth provider; community ban reports; provider status posts | G19 |
| P-3 | Rate limits and subscription windows reset on provider schedules the gateway only approximates; requests burn against an exhausted window | 4 | 3 | 12 | router | Reserve percentage plus window headroom already read per account; countdowns in UI; on 429 prefer the next tier instead of walking every model | 429 rate per account/model; reserve skip count; `route_trail` fallback reasons | G7, F14 |
| P-4 | Pricing changes or a wrong catalog price make budgets and `cost_micros` wrong (under-charge hides abuse; over-charge blocks users) | 4 | 3 | 12 | gateway/store | `models.dev` sync plus provider-declared pricing with per-provider currency (`provider_profiles.currency/usd_rate`, schema v52, ADR 0078); manual price override; price age surfaced | `rrouter_model_sync_last_success_timestamp_seconds`; catalog diff volume; budget-vs-invoice drift | ADR 0078 |
| P-5 | Model deprecation/retirement (404, renamed ids, context changes) breaks pinned aliases and combos | 4 | 2 | 8 | router | `is_retired` marking in the catalog (`rrouter-router/src/catalog.rs`), deprecation flag in model rows, alias/ combo edit path, probe-detected 404 | 404/400 `model_not_found` rate; catalog rows newly marked retired | G10 |
| P-6 | Correlated upstream outage: many accounts sit behind one provider or region, so failover has nowhere to go | 4 | 3 | 12 | router | Provider/account diversity in combos; breaker cooldowns; priority groups; an operator-visible plan (`/api/route/explain`) before an incident | simultaneous breaker opens across accounts; zero eligible candidates rate; 503 `no_candidates` | F4, G2 |
| P-7 | OAuth refresh races or revocation leave connections permanently 401 while the breaker keeps probing | 4 | 3 | 12 | auth | Single-flight refresh with a persisted token; revoke handling marks the connection; UI status; refresh failure counter | refresh failure rate; 401 attempts per connection; probe failures after refresh | — |
| P-8 | Client-visible model names drift (alias removed, combo renamed) and agent configs break on upgrade | 3 | 3 | 9 | product | Aliases are additive and versioned; disabled models answer a typed error; release notes list removed names; surface map covers docs/UI | alias-miss rate; 404 model errors after a release | G9 |

## Security risks

Threat model: the operator's host is trusted; the admin API is the security boundary. Everything
below is either a way past that boundary or a way the boundary's failure becomes total.

| ID | Risk (cause → effect) | L | I | Score | Owner | Mitigation | Detection signal | Ref |
|---|---|---|---|---|---|---|---|---|
| S-1 | Credential theft: the SQLite file plus `master.key` on the same volume decrypts every provider credential (AES-256-GCM, `crates/rrouter-store/src/crypto.rs`; key file forced to 0600 by `restrict_key_file`) | 2 | 5 | 10 | store/ops | Volume encryption and off-host backups documented; key from env in managed deployments; master-key rotation is **not supported** (`crates/rrouter-gateway/src/config.rs:501-504`: the cipher is bound at open) — record as an accepted gap | failed permission check warnings; `master.key` mtime/permission audit; unusual DB copy | ADR, crypto.rs |
| S-2 | Remote admin exposure: default bind is loopback (`DEFAULT_HOST`, `config.rs:15`); a non-loopback bind requires `allow_remote_admin` + `admin_token` (`main.rs:605-618`) and the token comparison is constant-time (`lib.rs` `access`, `constant_time_eq`) — but remote mode is token-only, so one leaked token is total control | 3 | 5 | 15 | gateway/ops | Reverse proxy TLS in front; token rotation; session roles (`admin/member/viewer`) with CSRF on unsafe methods (`auth.rs` `CSRF_HEADER`); admin-scoped keys instead of a shared token; audit trail | admin auth failures; audit rows from unexpected IPs; `admin_token` present in env of a container with an exposed port | main.rs, lib.rs |
| S-3 | SSRF via a custom provider: `base_url` accepts any absolute `http(s)` host, including loopback, RFC1918 and link-local metadata (`crates/rrouter-gateway/src/routes/providers.rs` `base_url`); connection `base_url_override` validates only placeholder hosts (`rrouter-auth/src/base_url.rs`); per-connection `proxy_url` is also accepted | 3 | 4 | 12 | gateway | Deny private/link-local targets by default (allowlist or explicit `allow_private_egress`), require https outside localhost, resolve then pin the IP; document that admin is trusted and network egress policy is the real control | outbound connections to private ranges; provider test/probe requests to unexpected hosts; egress flow logs | routes/providers.rs |
| S-4 | Prompt injection through tool results: RTK rewrites inbound `tool_result` content (`crates/rrouter-rtk/src/lib.rs:62,110`) and the gateway forwards it upstream; no injection classifier exists (grep for `injection|jailbreak` finds nothing) | 4 | 4 | 16 | rtk/gateway | Gateway must never execute tools or admin actions from model output; mark compressed content as untrusted in the wrapper; per-key RTK bypass; document that guardrails are pattern-based, not a security control | guardrail block rate; agent-reported hijack; RTK savings on content that later triggered tool calls | — |
| S-5 | Supply chain: CI runs `cargo audit` (`.github/workflows/ci.yml:149-150`) but there is no `deny.toml`; the built-in updater verifies only a `.sha256` fetched from the same release origin (`crates/rrouter-gateway/src/updates.rs:748-812`), so a compromised GitHub release passes verification | 3 | 5 | 15 | ops | Signed releases already exist (SBOM + provenance, `release.yml`); verify the signature in the updater, not just the checksum; add `cargo deny` (licenses/bans/sources); keep dependabot grouped and majors deliberate (`.github/dependabot.yml`) | checksum fetch failing closed; unexpected dependency additions; advisory count | ci.yml, updates.rs |
| S-6 | Secret leakage into logs, captures, webhooks or support bundles: capture redacts `authorization`, `x-api-key`, `cookie` and caps at 64 KiB, but bodies and tool arguments are otherwise stored, and PII redaction deliberately does not rewrite tool-call arguments | 3 | 4 | 12 | gateway | Redaction tests per header/body shape; capture off by default, TTL-bounded, admin-only; webhook payloads carry no secrets; document what a capture contains | captures containing key-shaped strings; webhook payload scans; audit of capture reads | ADR 0040, ROADMAP |
| S-7 | API-key guessing/replay: keys are 128-bit random with an `rrouter_` prefix and stored as SHA-256 (`hash_api_key`, `store.rs:5389`), so offline guessing is infeasible, but `require_api_key` defaults **false** (`config.rs:905-907`), leaving `/v1` open on a loopback-trusted host | 4 | 3 | 12 | gateway | Default-deny documented for any non-loopback deployment; startup warning; per-key scope checks; rotation via `sealed_secret` re-issue | keyless `/v1` traffic on a public bind; unknown-key rejections; key age | config.rs |
| S-8 | Egress/proxy feature misuse: `/api/egress` accepts http(s) base URLs with no private-range guard (`crates/rrouter-gateway/src/egress.rs` `EgressSpec::validate`), and admin-only routes can point deployments at internal hosts | 3 | 3 | 9 | gateway | Same private-range policy as S-3; per-egress rate caps (`max_rps`, `max_rpd`) already exist; audit every create/update | egress create/update audit rows; probe traffic to private ranges | egress.rs |
| S-9 | Session compromise: JWT session cookies are HttpOnly and validated against the DB per request, with CSRF on unsafe methods, but a stolen cookie is a full admin session until revoked | 2 | 4 | 8 | gateway | Short session TTL with refresh/rotation; revoke-others; device metadata; admin role split; audit trail | sessions from new IP/UA; revoke-others usage; concurrent session count | ROADMAP, ADR 0061 |

## Operational risks

| ID | Risk (cause → effect) | L | I | Score | Owner | Mitigation | Detection signal | Ref |
|---|---|---|---|---|---|---|---|---|
| O-1 | SQLite corruption or loss: WAL + `synchronous=NORMAL` (`store.rs:886-891`) trades a small power-loss window for throughput; disk-full or a bad `kill -9` can require restore | 2 | 5 | 10 | store/ops | `PRAGMA integrity_check` on startup and in the backup job; disk-space preflight; documented restore; retention keeps the file bounded | integrity_check result; SQLite error rate; disk-free alert | store.rs |
| O-2 | Backup/restore is only proven on a small CI database: `backup_to` is `VACUUM INTO` and refuses an existing path (`store.rs:4764-4790`); the CI drill (`ci.yml:134`) does not cover multi-GB files or long-running writes | 3 | 4 | 12 | ops | Restore drill quarterly with a production-sized copy; verify row counts and a post-restore request; store backup age/outcome as a metric; off-host target | backup age; last restore drill date; backup duration trend | ci.yml |
| O-3 | Forward-only migrations block rollback: `SCHEMA_VERSION = 52`, each migration bumps `PRAGMA user_version`, and a newer database is refused (`migrations.rs:665-687`) | 4 | 3 | 12 | store/ops | Expand/contract only (add columns/tables before use, drop after two releases); mandatory pre-upgrade backup; rollback = restore, documented; CI upgrade-from-old-schema tests | startup refusal after downgrade; migration duration; failed migration count | migrations.rs |
| O-4 | Single-node limits: one binary + SQLite, no HA, no shared limiter; breaker/cooldown state is in memory, so a restart forgets benched accounts and re-hammers them (audit F11) | 5 | 3 | 15 | ops | Publish the capacity envelope (concurrency, streams, DB write rate); restart-safe cooldown persistence; Postgres/multi-node explicitly deferred (PLAN "Deferred"); document the one-node blast radius | CPU/RSS/DB write saturation; 503 rate; incidents per deploy | F10, F11 |
| O-5 | Disk growth: usage, attempts, captures, cache and webhooks all grow; retention must actually run and chunk (`prune_chunked`, `store.rs:4706`) | 3 | 3 | 9 | store/ops | Retention defaults documented and surfaced; chunked deletes; cache row bounds; per-table growth metric | DB size trend; prune deleted rows; retention sweep errors | state.rs, store.rs |
| O-6 | Upgrade regression: self-update stages a binary and verifies only a checksum; there is no canary/staged rollout inside the product | 3 | 3 | 9 | ops | Release gate (`scripts/verify.sh`) plus image smoke; canary deployment is an operator concern and documented; keep the previous artifact and the pre-upgrade backup | post-upgrade error rate; rollback count; update apply failures | release.yml |
| O-7 | Time/clock dependence: budgets, subscription windows, sessions and breaker timings use wall-clock seconds; NTP skew or a clock jump misfires windows | 2 | 3 | 6 | ops | Monotonic where possible; tolerate small skew; NTP requirement documented; alert on clock jump | window headroom anomalies at the hour boundary; session expiry spikes | state.rs |
| O-8 | Observability gaps make incidents guesswork: metrics exist for requests, attempts, breaker, cache, guardrails and model sync, but there are no SLO alerts or lost-usage detector shipped | 3 | 3 | 9 | ops | Ship alert rules (error rate, p99, breaker open, usage-row deficit, backup age) with the Grafana dashboard; soak invariants become production checks | alert coverage; MTTR; undetected-incident count | ROADMAP, audit §soak |
| O-9 | Master-key rotation is impossible without a re-encryption path (`config.rs:501-504` rejects changing it at reload), so a suspected key leak has no clean remediation | 3 | 4 | 12 | store | Ship an offline re-encryption command (`rrouter admin rekey`) before 1.0; until then the runbook is "rotate every provider credential" | key-change attempts; credential rotation count | config.rs |

## Product risks

| ID | Risk (cause → effect) | L | I | Score | Owner | Mitigation | Detection signal | Ref |
|---|---|---|---|---|---|---|---|---|
| D-1 | Scope creep: 15 competitor gaps pull work away from round-1 robustness; a half-finished round 1 is worse than a narrow, correct gateway | 4 | 4 | 16 | product | PLAN round order is a gate, not a wish list: round 2 starts only when every R1 "done when" is green; new asks land in the ranked gap table, not in the current round | round-1 items still open; new slices opened before R1 closes; gate failures | PLAN.md |
| D-2 | Parity trap: OpenRouter's per-request routing surface keeps growing, so "drop-in replacement" is a moving target with no exit condition | 4 | 3 | 12 | product | Define the compatibility contract (which fields, which semantics) and test it as a fixture; unsupported fields pass through or error loudly, never silently | client 400s on unknown fields; support tickets per client | G8, G9 |
| D-3 | Maintenance burden: every provider adds a manifest, an OAuth flow, dialect quirks and pricing; the team cannot keep them all correct | 4 | 3 | 12 | product | Tier providers (core / community / best-effort) with explicit support promises; contract tests are the entry price; provider-request issue flow already exists (`provider-request.yml`) | provider bug count per release; time-to-fix per provider; broken-provider age | G19 |
| D-4 | Trust concentration: a self-hosted gateway holds every credential; one compromise is total, which is a harder sell than a hosted router for some buyers | 3 | 4 | 12 | product | Security posture documented (encryption at rest, loopback default, audit trail, scoped keys); least-privilege keys; per-connection isolation; disclosure policy | security-questionnaire answers; incident count; audit findings | S-1, S-2 |
| D-5 | Commoditisation: hosted gateways with zero setup keep improving, so self-hosting must win on control, cost visibility and provider breadth, not on features alone | 3 | 3 | 9 | product | Keep the differentiators (OAuth subscriptions, cost accounting, one binary) sharp; publish benchmarks and the ops story; no hosted lock-in | adoption vs churn; issue topics; competitor release notes | gap analysis §3 |
| D-6 | Documentation and upgrade-path drift: names change across route → page → hook → endpoint → docs, and a stale doc costs more trust than a missing feature | 3 | 2 | 6 | product | `scripts/surface-map.py` gates docs/surfaces; release notes list behaviour changes; MAINTENANCE defines the doc refresh per release | surface-map check failures; stale-doc issues | AGENTS.md |

## Accepted risks (explicit)

| ID | Acceptance | Owner | Re-review |
|---|---|---|---|
| A-1 | Single-node only: no HA, no shared limiter, no Postgres. Accepted for self-hosted single-team deployments; multi-node stays deferred (PLAN). | coordinator | each major release |
| A-2 | Master-key rotation unsupported (O-9). Accepted until an offline rekey command ships; the runbook is credential rotation + restore. | store | before 1.0 |
| A-3 | Remote admin is token-only (S-2). Accepted with a reverse proxy and a mandatory token; sessions add roles but not mTLS. | gateway | each release |
| A-4 | No mid-stream resume: a stream can only retry before its first byte. Accepted; the mitigation is a clean terminal error plus honest partial usage (E-1, G15). | dispatch | each release |
| A-5 | Guardrails are pattern-based and not an injection defence (S-4). Accepted: the gateway is not an agent runtime and must never execute model-directed actions. | product | each release |
| A-6 | Custom `base_url`/egress can reach private networks (S-3, S-8). Accepted while admin is the trust boundary; revisit if team admins ever gain connection rights. | gateway | each release |

## Detection signal inventory (verified today)

| Signal | Where |
|---|---|
| `rrouter_requests_total`, `rrouter_request_duration_seconds`, `rrouter_attempts_total` | `crates/rrouter-gateway/src/metrics.rs`, `/metrics` admin-gated (`lib.rs` ops router) |
| `rrouter_breaker_open`, cache hit/miss, guardrail blocks, PII redactions, RTK bytes | same |
| `rrouter_model_sync_last_success_timestamp_seconds`, `rrouter_model_sync_failures_total`, `rrouter_model_sync_models` | `metrics.rs:346-370` |
| `/health`, `/ready`, `--healthcheck`, `--ready` | `crates/rrouter-gateway/src/routes/health.rs`, `main.rs` |
| Attempt trail per upstream try, trace/span ids, `route_trail` in usage | `store.rs`, ADR 0040 |
| Audit trail of admin mutations | `crates/rrouter-store/src/audit.rs`, ADR 0061 |
| Backup/restore drill | `.github/workflows/ci.yml:134`, `scripts/backup_restore_smoke.py` |

Gaps in detection, to close with round 1b: no alert rules shipped, no lost-usage detector, no
per-provider parse-error metric distinct from generic attempt status, no breaker-state history,
no in-flight/TTFT/retry-reason gauges, no writer-rejection counter. ARCHITECTURE §2.3 lists the
same set; this page is the owner-of-record for it.

Open-questions status: a team key plans only its own team's accounts and connection create/update
sits in the admin-only router, so Q1 stays "admin trusted" — re-verify if connection rights ever
reach a team admin.

## Round 1b backlog (derived from this register)

Every `open` or `partial` engine row, in the order the scores say to fix it. This is the
register's answer to "what is left", and it is the input to the round-1b scoping.

| Order | Risk | Work | Slice |
|---|---|---|---|
| 1 | E-5 | Auth before body and permit, header/body deadlines, 8–16 MiB route caps, finite default `max_concurrency` | R1.edge |
| 2 | E-14 | Error-class retry policy, `Retry-After` honoured (header actually set on the passthrough 429/503), account-scoped 429, deterministic jitter | R1b dispatch |
| 3 | E-4 | Route the free-mode probe success through a ticket so it cannot close an `Open` breaker | R1b dispatch |
| 4 | E-8 | `RequestGuard` on `Drop` writes the 499 usage row for a non-streaming disconnect | R1.edge |
| 5 | E-13 | `MAX_FRAME_BYTES` + persistent scan offset in `rrouter-core/src/sse.rs` | R1b core |
| 6 | E-11 | `Store::drain` on the shutdown path; reload rebuilds the retry budget | R1.edge |
| 7 | E-10 | Read-only WAL read pool, writer-rejection metric, short-TTL key/alias cache | R1b store |
| 8 | E-16 | Panic isolation → 500 with a usage row | R1b edge |
| 9 | E-7 | Same-dialect raw passthrough when no guardrail/redaction is active | R1b edge |
| 10 | E-15 | Evict breaker entries for deleted connections; cap capture writes; decide HTTP/2 | R1b router/edge |

Detection work that gates all of the above from being *trusted* in production: the gauges and
counters in §detection gaps, plus alert rules for error rate, p99, breaker-open, usage-row
deficit, backup age and model-sync age.

## Open questions

1. Does any team-admin path allow creating a connection with `base_url_override`? If yes, S-3
   escalates from "admin trusted" to "tenant boundary" and must be fixed before multi-tenant use.
   (Current reading: connection create/update is in the admin-only router, `lib.rs`.)
2. What is the supported ceiling (concurrent streams, requests/s, DB writes/s) on the reference
   machine? Needed for O-4 and for the compatibility contract; the soak script must produce it.
3. Which OAuth providers have a documented allowed-use of third-party clients? Needed to scope
   P-2 and G19; unanswered providers stay "experimental".

## Change log

| Date | Change |
|---|---|
| 2026-12-11 | Initial register: E-1…E-15 from the audit, provider/security/operational/product risks verified in the tree, acceptances A-1…A-6. |
| 2026-12-11 | Round-1 join: engine table gains a `Status` column re-verified in the tree. Landed E-1, E-2, E-3, E-6, E-9, E-12; partial E-4, E-7, E-10, E-15; open E-5, E-8, E-11, E-13, E-14 and new E-16 (no panic isolation). Top risks re-ranked by what is actually open; round-1b backlog added. |
