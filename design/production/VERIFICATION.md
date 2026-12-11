# Verification and test strategy

Owner: p-quality. Status: draft for production round 1 (`design/production/PLAN.md`).
Inputs: [core-robustness-audit.md](core-robustness-audit.md) (findings F1–F15),
[competitor-gap-analysis.md](competitor-gap-analysis.md),
[PLAN.md](PLAN.md).

Every statement about what RRouter does **today** was read out of the working tree on
2026-12-11 and cites a file and symbol. Statements about work that lands in round 1 name
the slice that owns the file. Numbers that have not been measured are labelled
`unmeasured`.

The document has three consumers:

1. **Slice authors** — §4 and §7.1 are the exit criteria; a slice is not done until its
   row passes.
2. **The verifier** — §3 and §8 say which gate runs what and with which budget.
3. **Release** — §7.2 is the round-1 acceptance gate. Nothing is called production-ready
   outside it.

---

## 1. Method and rules

- A test must fail on the parent commit before the fix lands. The slice report pastes
  that failing output; the verifier re-runs the test, not the story.
- A test that would pass under the old bug is not a regression test. Where a current test
  pins the broken behaviour (F1 and F3 do), the test is **updated in the same change**,
  and the slice report names it.
- Time-dependent behaviour is tested with `tokio::time::pause()` or the chaos harness's
  `paced`/`delayed` builders (`crates/rrouter-gateway/tests/support/chaos.rs:175,179`),
  never with sleeps over one second.
- Flaky is a bug: a test that fails intermittently is quarantined and fixed, not retried
  in CI.
- Proptest failures are committed as seed regressions under
  `crates/<crate>/proptest-regressions/`.
- Benchmarks run on one documented Linux runner, not developer laptops; macOS numbers are
  informational only.

---

## 2. What exists today (verified)

Test count method: `grep -rE '^\s*#\[(tokio::test|test)'` per crate, read on 2026-12-11
after the round-1 slices landed (`fuzz/` is its own workspace and is not counted).
Total **1,538** test functions, of which 3 are `#[ignore]`d pins (the `Retry-After`
trio in `tests/chaos.rs`, round 1b).

| Crate | Unit (`src/`) | Integration (`tests/`) | Integration files |
| --- | --- | --- | --- |
| `rrouter-gateway` | 306 | 535 | 33 |
| `rrouter-auth` | 131 | 30 | 4 |
| `rrouter-translate` | 107 | 56 | 3 |
| `rrouter-store` | 73 | 109 | 5 |
| `rrouter-router` | 78 | 88 | 2 |
| `rrouter-core` | 12 | 0 | 0 |
| `rrouter-caveman` | 9 | 0 | 0 |
| `rrouter-rtk` | 4 | 0 | 0 |
| `rrouter-ui` | 0 | 0 | 0 |

The gateway integration suite is the centre of gravity: `tests/proxy.rs` alone is 9,457
lines and 186 tests, plus 32 more files (`auth.rs`, `models.rs`, `reload.rs`, `egress.rs`,
`free_mode.rs`, `otel.rs`, `webhooks.rs`, `chaos.rs`, …). It drives the real `app()` router through
`tower::ServiceExt::oneshot` (`crates/rrouter-gateway/tests/support/gateway.rs:1-45`:
`Gateway`, `Exchange`), not a hand-rolled fake.

### 2.1 Layers and where they run

| Layer | What it is | Location | In `scripts/verify.sh`? |
| --- | --- | --- | --- |
| Static | `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -D warnings`, `scripts/no-comments.py --check` | gate steps 1–3 | yes |
| Unit + integration | `cargo test --workspace --locked` | steps 4 | yes |
| Dashboard unit | `node --test` via `tsx --test`, ~100 assertions in 12 files | `ui/tests/*.test.ts`, `ui/package.json:10` | yes (step 5) |
| Dashboard flows | Playwright, 12 tests in 4 specs | `ui/tests/browser/*.spec.ts`, `ui/package.json:11` | yes (step 9, only when UI is built) |
| Config refusals | three startup refusals: wildcard CORS, remote bind without opt-in, remote admin without token | step 7 | yes |
| Surface map | routes/handlers/docs/screenshots consistency | `scripts/test-surface-map.sh` | yes (step 8) |
| End-to-end | real release binary + mock upstreams: `e2e_smoke.py` (279 lines), `oauth_smoke.py` (266), `free_mode_smoke.py` (535) | steps 9 | yes |
| Backup/restore drill | `backup_restore_smoke.py` (247) | step 10 | yes |
| Fault matrix | `cargo test -p rrouter-gateway --test chaos`: 23 asserting tests over the `Fault` catalogue, 3 `#[ignore]`d for round 1b | `crates/rrouter-gateway/tests/chaos.rs` + `tests/support/chaos.rs` | yes (inside step 4) |
| Property tests | 2 `proptest!` blocks (no-panic on arbitrary bytes, chunk-boundary invariance, bounded allocation, huge index rejected) | `crates/rrouter-translate/tests/properties.rs` | yes (inside step 4) |
| Manual load probe | `scripts/load_test.py` (156 lines) | not wired | **no** |
| Soak (manual) | `scripts/soak.sh` — RSS/fd/thread deltas after warm-up, usage-row completeness | not wired | **no** |
| Un-gated smokes | `combo_smoke.py` (497), `model_presets_smoke.py` (514), `antigravity_smoke.py` (603), `image_smoke.sh` | not wired | **no** |

Gate order is `scripts/verify.sh` steps 1–10; `--quick` skips the release build and steps
9–10, `--no-ui` skips the dashboard build. A missing tool fails the gate rather than
skipping it (`need()` at `scripts/verify.sh:78-81`).

### 2.2 What the existing layers actually prove

- **In-process integration is real**: the `Gateway` support type builds the production
  router with a temp data dir, registers providers, and returns body bytes, timing,
  `first_byte` and `body_error` (`tests/support/gateway.rs:20-50`), so stream framing and
  usage rows are observable.
- **Smoke coverage is narrow but end-to-end**: `e2e_smoke.py` proves one dialect pair
  (Anthropic client, OpenAI-speaking provider) at `scripts/e2e_smoke.py:199-212`, 401
  fallback inside 2 s (:178-179), admin key redaction (:187), and search citations
  (:220-223). It does not cover the other pairs.
- **Chaos faults are assertions now**: `tests/chaos.rs` covers truncation, reset,
  stall-before-headers, stall-after-first-frame, error-after-200 before and after content,
  HTML 200, JSON 200 on a stream request, a 256 KiB unframed first frame, gzip and huge
  bodies, and Anthropic `overloaded_error` (`tests/chaos.rs`, 23 green).
- **Property tests exist**: `crates/rrouter-translate/tests/properties.rs` proves no panic
  on arbitrary bytes and chunk-boundary invariance for the decoders, plus a counting global
  allocator bound (`MAX_STREAM_SLOTS = 128`, `crates/rrouter-translate/src/lib.rs:196`).
- **Fuzzing exists**: `fuzz/` (own workspace, 6 targets: `sse_framer` and the five
  decoders), run commands in ADR 0080.
- **`load_test.py` measures**: request latency p50/p95/max, stream TTFB median/max,
  wall-clock rps, token throughput, status histogram (`scripts/load_test.py:112-140`).
  It spends provider tokens, so it is not in the gate.

### 2.3 Gaps that remain after round 1

| Gap | Evidence |
| --- | --- |
| Property coverage is thin, not absent | `crates/rrouter-translate/tests/properties.rs` covers the decoders only; the SSE framer, the redactor and the request parsers have no proptest, and `rrouter-core` has no proptest dev-dependency. |
| Fuzzing is not scheduled | `fuzz/` exists with 6 targets but nothing runs them: no nightly job, no corpus in the repo, no seed regression file. |
| Chaos covers the gateway, not the codec cap | the huge-frame pin passes via `peek_first_frame`'s 256 KiB limit; `rrouter-core`'s `SseCodec` still has no `MAX_FRAME_BYTES` (grep count 0 in `sse.rs`), so F13's memory ceiling is open. |
| Soak exists but is manual | `scripts/soak.sh` is not referenced by `scripts/verify.sh` and nothing reads a tokio task gauge (none exists in `metrics.rs`). |
| `Retry-After` trio still ignored | 3 `#[ignore]`d tests in `tests/chaos.rs`; the gateway emits no `Retry-After` header today. |
| No benchmark harness | no `criterion`, `[[bench]]`, `tokio-metrics` or `dhat` in any manifest; `load_test.py` reports no p99, no memory, no added-overhead baseline. |
| No dialect-pair matrix | the only cross-dialect end-to-end assertion is one pair in `e2e_smoke.py:203-214`; the 6-dialect matrix in §5 does not exist. |
| Four acceptance scripts are not gated | `combo_smoke.py`, `model_presets_smoke.py`, `antigravity_smoke.py`, `image_smoke.sh` — none referenced by `scripts/verify.sh`. |
| No stream/TTFB metrics | `crates/rrouter-gateway/src/metrics.rs` exports counters and one request-duration histogram (`rrouter_request_duration_seconds`); there is no in-flight gauge and no TTFB histogram, so soak cannot assert back-pressure from `/metrics` alone. |

---

## 3. Target pyramid

| Level | Contents | Runtime budget (goal) | Runs on |
| --- | --- | --- | --- |
| L0 static | fmt, clippy `-D warnings`, no-comments, surface map | ≤ 3 min | every PR |
| L1 unit + property | crate unit tests + proptest in `rrouter-core` and `rrouter-translate` | ≤ 4 min | every PR |
| L2 integration | `cargo test --workspace`, incl. chaos fault matrix | ≤ 12 min | every PR |
| L3 dashboard | node unit tests, vite build, Playwright flows | ≤ 8 min | every PR |
| L4 end-to-end | release binary against mock providers, every dialect pair | ≤ 6 min | every PR |
| L5 fuzz | `cargo fuzz run <target>` with corpus | 10 min/target | nightly |
| L6 soak + bench | fault-mixed load, invariants, benchmark table | 1 h nightly, 24 h pre-release | nightly / release |

PR gate = L0–L4 (`scripts/verify.sh`). Nightly = L5 + L6-soak-1h. Pre-release = L6 24 h +
the benchmark table within targets (§6.2).

---

## 4. Finding → test acceptance matrix

Each row is the minimum proof that the finding is closed. **Status** is read from the
working tree on 2026-12-11; a `landed` row cites the test that exists now, an `open` row
cites the test that must be written.

| Finding | Status | Test (landed) / test to write | Where | Pass condition |
| --- | --- | --- | --- | --- |
| F1 truncated/failed streams as success | **landed** | `openai_stream_without_terminal_is_an_error`, `openai_stream_cut_inside_a_tool_call_is_an_error`, `responses_failed_event_surfaces_the_message`, `anthropic_stream_without_message_stop_is_an_error`; gateway: `a_stream_without_its_terminal_frame_is_not_a_clean_stop` | `crates/rrouter-translate/tests/hardening.rs`, `crates/rrouter-gateway/tests/chaos.rs` | decoder errors with the provider message; client stream ends abnormally |
| F2 unbounded index allocation | **landed** | `openai_huge_tool_index_is_rejected`, `anthropic_huge_block_index_is_rejected`, `encoders_tolerate_an_absurd_tool_index`, `a_huge_stream_index_is_rejected_without_a_large_allocation` (counting allocator) | `tests/hardening.rs`, `tests/properties.rs`, `MAX_STREAM_SLOTS = 128` at `crates/rrouter-translate/src/lib.rs:196` | index ≥ 128 rejected; allocation bounded |
| F3 commit at headers | **landed** | `an_openai_error_frame_before_the_first_content_fails_over`, `a_failed_responses_event_before_the_first_content_fails_over`; `an_error_after_a_200_fails_over_to_the_next_account` | `crates/rrouter-gateway/tests/dispatch_faults.rs`, `tests/chaos.rs` | 200 + error frame reaches candidate 2 with no client bytes spent |
| F4 breaker success on failed streams / stale epoch | **landed** (gateway path) | `retries_count_as_one_breaker_failure`, `streamed_success_settles_the_breaker_on_drop`, `breaker_trips_opens_probes_and_reopens`, `fallback_uses_second_candidate_and_opens_first_breaker`; breaker unit tests for epoch | `crates/rrouter-router/tests/routing.rs` + `src/breaker.rs` | in-stream failure counts once; stale success leaves `Open` |
| F5 pre-auth body/permit exhaustion | **open** | `auth_is_checked_before_the_body_is_read`, `a_slow_body_cannot_hold_a_permit`, `default_concurrency_is_finite` | `crates/rrouter-gateway/tests/proxy.rs`, `tests/config_file.rs` | unauthenticated request closes before upstream contact; trickling body hits the read deadline; default `max_concurrency` non-zero (today `0` at `config.rs:1507`) |
| F6 no idle/first-byte timeout | **landed** (timeouts) / **open** (budget clamp) | `a_stall_before_headers_trips_the_first_byte_timeout`, `a_stalled_stream_trips_the_idle_timeout_and_records_a_failure`, `a_stall_before_headers_is_answered_within_the_first_byte_timeout`, `a_stalled_stream...`; to write: `a_runaway_attempt_is_clamped_to_the_remaining_budget` | `tests/dispatch_faults.rs`, `tests/chaos.rs`, `crates/rrouter-router/` | terminal error at timeout + ε; total time ≤ budget + backoff |
| F7 thinking signature dropped | **landed** (translate) / **open** (proxy reassemble) | `anthropic_thinking_signature_survives_the_round_trip`, `anthropic_server_tool_blocks_pass_through`, `anthropic_only_blocks_are_dropped_for_other_dialects` | `tests/hardening.rs`; proxy `reassemble` is round 1b (#36/#39) | signature reaches the client encoder; non-streaming reassembly keeps it |
| F8 disconnect leaves no usage row | **open** | `a_client_abort_records_a_499_usage_row`, `a_disconnected_stream_keeps_its_estimated_tokens` | `crates/rrouter-gateway/tests/proxy.rs` | row exists after abort in both modes; status 499; estimated tokens > 0 |
| F9 unbounded reads / malformed 200 | **landed** | `an_oversized_success_body_fails_without_buffering_it_all`, `an_html_page_on_a_stream_fails_over`, `an_html_page_on_a_json_request_is_a_retryable_upstream_failure`, `a_tool_call_without_arguments_reassembles_to_empty_input`, `a_json_body_on_a_stream_request_is_an_error`, `an_oversized_error_body_is_truncated` | `tests/dispatch_faults.rs`, `tests/chaos.rs` | 200 with HTML fails over; oversized body rejected without buffering; `input: {}` survives |
| F10 SQLite on workers | **landed** | `a_locked_connection_does_not_park_every_worker`, `full_queue_rejects_then_backpressures_without_losing_accepted_rows`, `cache_hits_land_off_the_read_path_and_survive_drain` | `crates/rrouter-store/src/writer.rs` tests | runtime keeps ticking while the connection is held; nothing accepted is lost |
| F11 shutdown loses rows / reload mismatch | **open** | `sigterm_keeps_the_rows_of_aborted_streams`, `a_reload_moves_the_retry_budget_with_the_timeout` | `crates/rrouter-gateway/tests/reload.rs`, `proxy.rs` | after restart every in-flight request has a row; dispatcher budget equals post-reload timeout |
| F12 indexless parallel calls collapse | **landed** | `openai_parallel_calls_without_index_stay_separate`, `openai_calls_sharing_an_index_but_not_an_id_stay_separate`, `openai_indexless_continuation_with_repeated_id_stays_on_one_call` | `tests/hardening.rs` | two calls stay separate; a repeated id continues one |
| F13 unbounded/quadratic SSE frame | **open** | to write: `a_frame_past_the_cap_is_an_error`, `a_split_frame_decodes_once` + criterion | `crates/rrouter-core/src/sse.rs` (no `MAX_FRAME_BYTES`), `crates/rrouter-translate/benches/` | `push` errors past the cap; decode chunk-invariant; ≤ 2.2× time for 2× bytes. The gateway huge-frame pin passes only via `peek_first_frame`'s 256 KiB limit |
| F14 retry replay and `Retry-After` | **open** (trio ignored) | `retry_after_seconds_reaches_the_client`, `retry_after_http_date_reaches_the_client_as_seconds`, `retry_after_beyond_a_day_is_capped` are written and `#[ignore]`d; to write: `an_attempt_after_the_first_byte_is_not_retried` | `tests/chaos.rs`, `crates/rrouter-router/` | `Retry-After` reaches the client; one send per candidate after the first byte |
| F15 redactor O(n²) carry | **open** | criterion bench only | `crates/rrouter-translate/benches/` | time per delta linear within 2.2× |

F15 is low severity and has no user-visible assertion; it is closed by the bench, not a
new integration test.

Landed/open is read from the tree. The audit's own F-list is stale in seven places
(`ARCHITECTURE.md` §2 and #47 reached the same conclusion); quote this table, not the
audit, for current state.

---

## 5. Dialect-pair scenario suite (end to end)

Inbound dialects are taken from `crates/rrouter-core/src/dialect.rs:5-11`
(`OpenAiChat`, `OpenAiResponses`, `AnthropicMessages`, `OpenAiEmbeddings`,
`GoogleCodeAssist`, `QoderAgent`); the translate entry points are
`parse_request`/`parse_response` (`crates/rrouter-translate/src/lib.rs:25,66`) and
`StreamDecoder`/`StreamEncoder`.

Text-only matrix, every cell run in both `stream:true` and `stream:false`:

| Client → \ Upstream → | OpenAI Chat | OpenAI Responses | Anthropic | CCA | Qoder |
| --- | --- | --- | --- | --- | --- |
| OpenAI Chat | ✓ | ✓ | ✓ | ✓ | ✓ |
| OpenAI Responses | ✓ | ✓ | ✓ | n/a | n/a |
| Anthropic | ✓ | ✓ | ✓ | ✓ | ✓ |

Embeddings has one pair (OpenAI Chat ↔ `OpenAiEmbeddings`) and is asserted separately.
`n/a` cells are dialects that cannot express the shape; a 400 with a named reason is the
correct answer and is asserted too.

Each cell asserts the same contract:

1. **Shape** — response parses with the client dialect's own parser; status and
   content-type match the dialect (SSE for streams).
2. **Text** — the reply text equals the mock's text exactly, with no wrapper leakage.
3. **Usage** — prompt/completion tokens from the mock are preserved; a usage row exists
   with the mapped model, provider and a non-zero cost.
4. **Tools** — a two-call parallel tool turn keeps ids, names and arguments separate, and
   the follow-up request round-trips the `tool_result`/`tool_use` shape.
5. **Thinking** — Anthropic upstream: a `thinking` block with `signature` survives the
   stream (this is F7's end-to-end proof; unit tests alone do not prove the encoder path).
6. **Terminal** — the stream ends with the dialect's own terminal frame, and a truncated
   upstream never produces a clean stop (F1).
7. **Failure mapping** — an upstream 429/5xx becomes the client dialect's error shape with
   the provider message, not a 200.
8. **No leakage** — the upstream base URL, account id and `x-api-key` never appear in the
   client response or the response headers.

Implementation: a new `scripts/dialect_matrix.py` next to `e2e_smoke.py`, same shape
(stdlib HTTP mock + real release binary + temp data dir), driven by a table of
`(client_path, upstream_path, stream, scenario)`. It must not re-implement the mock: the
Rust chaos harness is the source of truth for in-process faults, the Python mock only for
the wire-level matrix. This script is unowned in the current roster and needs a home in
`scripts/` (§9).

---

## 6. Benchmarks

### 6.1 Method

- **What is measured**: added latency, not absolute latency. Every run does the same
  request set twice — direct to the mock, then through the gateway — and reports
  `gateway − direct` per percentile. Absolute numbers are recorded for context only.
- **Environment**: one named Linux runner (vCPU count, kernel, governor documented in the
  results table), release build (`cargo build --release --locked`), loopback mock with
  zero artificial delay, `TCP_NODELAY`, warm page cache, 5,000 warm-up requests discarded.
- **Sampling**: ≥ 30,000 requests for p99 (300+ samples per percentile), 5 repetitions;
  report the median run and the spread. A > 10% run-to-run drift invalidates the run.
- **Closed vs open loop**: throughput is measured closed-loop at fixed concurrency;
  latency-under-load is measured open-loop at a fixed arrival rate (so retries and
  back-pressure are visible). Both are reported; a target is only met when both pass.
- **Accounting on**: usage writes, budget hold and API-key verification enabled, because
  those are on the request path today (`crates/rrouter-gateway/src/proxy.rs` request
  path; `Store::verify_api_key`).
- **What is excluded and why**: TLS termination to the client (benchmarks are plaintext;
  TLS cost is a constant per request and would mask the delta), real providers, and the
  dashboard.

### 6.2 Targets

These are release-gating targets. They are `unmeasured` today; the first run recorded in
§6.5 either meets them or produces a documented, dated revision of this table — not a
silent miss.

| Metric | Definition | Target | Mode |
| --- | --- | --- | --- |
| Added latency, non-stream | p50 / p99 of (gateway − direct) for a 512 B request and 2 KiB JSON reply | p50 ≤ 2 ms, p99 ≤ 10 ms | c=32, 30k reqs |
| Added TTFB, stream | p50 / p99 of (gateway first byte − direct first byte), mock sends headers + first frame immediately | p50 ≤ 2 ms, p99 ≤ 12 ms | c=32, 10k streams |
| Throughput, non-stream | completed requests/s, zero errors | ≥ 3,000 req/s at p99 ≤ 25 ms | c=64, 8 vCPU |
| Throughput, stream | completed streams/s, 5 frames per stream | ≥ 1,000 streams/s, zero errors | c=64, 8 vCPU |
| Concurrency scaling | p99 at c=256 vs c=32 | ratio ≤ 4×, no errors; 503 only above `max_concurrency` | c=32/256 |
| Memory, idle | RSS after start, no traffic | ≤ 120 MiB | — |
| Memory per active stream | (RSS at 1,000 concurrent streams − idle RSS) / 1,000 | ≤ 96 KiB | 1,000 streams, 60 s |
| Memory stability | RSS growth between minute 5 and minute 60 | ≤ 5% | 1 h soak |
| Startup | exec → first 200 on `/health` (`/health` at `crates/rrouter-gateway/src/lib.rs:356`) | p95 ≤ 300 ms warm, ≤ 700 ms cold | 20 runs |
| Shutdown | SIGTERM → exit with every in-flight row written | ≤ `shutdown_grace_secs` + 2 s | 20 runs |
| SQLite write throughput | usage rows/s through the batched writer | ≥ 10,000 rows/s sustained, request-path enqueue p99 ≤ 1 ms | 1M rows |
| DB-free route under maintenance | `/health` p99 while `VACUUM INTO` + a 1M-row chunked prune run | ≤ 10 ms | 30 s window |
| Codec | `SseCodec` decode throughput at 1 B and 8 KiB chunks | ≥ 50 MB/s, 2× bytes ≤ 2.2× time | criterion |

The 96 KiB per-stream bound assumes one permit, one `UsageRecord`, the codec buffer and
the redactor carry; it is a **budget to verify**, not a measured fact. If the first run
exceeds it, the cause is a buffer that must be found before the target is relaxed.

### 6.3 Harness

Two harnesses, split by what each can measure:

1. **`crates/rrouter-gateway/src/bin/bench.rs`** — a Rust load generator plus its own
   mock upstream in one process:
   - `bench mock --port 20129 [--latency-ms N] [--chunks N]`
   - `bench run --url … --profile chat|stream --concurrency N --requests N --json`
   - `bench soak --minutes N --stream-ratio 0.6 --fault-mix …`
   It reports p50/p90/p99/p99.9, error classes, RSS samples, and a JSON document the
   nightly job keeps as an artifact.
   *Why not `load_test.py`*: at 3,000 req/s a thread-per-request Python client is the
   bottleneck (GIL plus `urllib` overhead), so it cannot measure the gateway's ceiling.
   `load_test.py` stays as the live-provider probe and gains only `--json` and a p99 line.
2. **`crates/rrouter-translate/benches/codec.rs`** (criterion) — `SseCodec` and each
   decoder at 1-byte and 8 KiB chunking; guards F13/F15 regressions at PR time when run
   manually and nightly when scheduled.

**Landed 2026-12-11:** `crates/rrouter-gateway/src/bin/bench.rs` (`mock`, `run`,
`compare`; `bench soak` above is still `scripts/soak.sh`), the `[[bin]] bench` entry in
`crates/rrouter-gateway/Cargo.toml`, `crates/rrouter-translate/benches/codec.rs` with
`criterion` as a dev-dependency only (not in the lock before this change; dev-only, so no
release binary links it), and `scripts/bench.sh`, which is the §6.4 procedure end to end:
release build, mock, seeded key + connection, direct-then-gateway chat and stream, the
c=32 vs c=256 scaling pair, `compare`, artifacts under `$BENCH_OUT`
(`BENCH_REPEATS` picks the median-p99 run).

### 6.4 Baseline procedure

```sh
cargo build --release --locked
cargo run --release --bin bench -- mock --port 20129 &
./target/release/bench run --url http://127.0.0.1:20129 --profile chat \
    --concurrency 32 --requests 30000 --json > direct-chat.json
RROUTER_DATA_DIR=$(mktemp -d) ./target/release/rrouter &
./target/release/bench run --url http://127.0.0.1:20128 --profile chat \
    --concurrency 32 --requests 30000 --json > gateway-chat.json
./target/release/bench compare direct-chat.json gateway-chat.json
```

1. Same binary, same profile, direct first (the mock never changes between runs).
2. Seed one key, one provider, one model before the run; assert `/health` is 200.
3. Run stream and non-stream profiles, then the c=256 scaling profile.
4. Repeat 5× and keep the median p99 run; attach the JSON files to the release.
5. Run the 1 h soak with the fault mix from `PLAN.md` R1.chaos; assert §7.2 invariants.

### 6.5 Results

| Date | Runner | Profile | p50 | p99 | Notes |
| --- | --- | --- | --- | --- | --- |
| 2026-12-11 | r3-bench, macOS arm64 (three peer agents compiling), release | direct chat, c=32, 30k | 0.42 ms | 4.0 ms | mock only; 41.6k req/s |
| 2026-12-11 | ″ | gateway chat, c=32, 30k | 46.2 ms | 129.4 ms | +45.8 ms p50; 635 req/s; 0 errors |
| 2026-12-11 | ″ | direct stream, c=32, 10k | 0.43 ms (TTFB 0.35 ms) | 1.1 ms (TTFB 0.87 ms) | 66.4k streams/s |
| 2026-12-11 | ″ | gateway stream, c=32, 10k | 45.3 ms (TTFB 45.0 ms) | 99.5 ms (TTFB 99.2 ms) | 650 streams/s; 0 errors |
| 2026-12-11 | ″ | gateway chat, c=256, 30k | 324.5 ms | 545.6 ms | 768 req/s; scaling ratio 4.22× vs c=32 |
| 2026-12-11 | ″ | codec, criterion | — | — | `sse_codec` 8 KiB chunks 3.08 µs for 2 KiB (≈0.66 GB/s) meets ≥ 50 MB/s; 1 B chunks 59.1 µs (≈35 MB/s) misses it |
| 2026-12-11 | r4-hotpath, macOS arm64, 10 vCPU, release `scripts/bench.sh` (host load 8–32: peer agents) | direct chat, c=32, 30k | 0.19 ms | 0.81 ms | mock only; 146.0k req/s |
| ″ | ″ | gateway chat, c=32, 30k, median of 5 | 6.7 ms | 33.4 ms | **+6.5 ms p50, +32.6 ms p99**; 3,616 req/s; 0 errors in 150,000; spread p50 6.4–7.9 ms, p99 15.8–82.4 ms |
| ″ | ″ | direct stream, c=32, 10k | 0.21 ms (TTFB 0.18 ms) | 0.51 ms (TTFB 0.46 ms) | 136.8k streams/s |
| ″ | ″ | gateway stream, c=32, 10k, median of 5 | 6.3 ms (TTFB 5.5 ms) | 32.2 ms (TTFB 31.9 ms) | **+5.4 ms p50 TTFB, +31.4 ms p99 TTFB**; 4,400 streams/s; 0 errors in 50,000; spread p50 4.7–8.8 ms |
| ″ | ″ | gateway chat, c=256, 30k | 72.8 ms | 1124.2 ms | 2,053 req/s; scaling ratio 33.7× — taken at load 32, not usable as a scaling number (see verdict) |
| ″ | ″ | gateway idle RSS | — | — | 31.0 MiB after start, no traffic |
| ″ | ″ | gateway chat, c=8, 40k, CPU probe | 1.72 ms | 2.92 ms | 1.47 ms CPU per request, 4,520 req/s, `RUST_LOG=warn` |

The first run is a baseline, not a pass: 635 req/s at c=32 is 4.7× short of the 3,000
target, p99 is 13× over the 10 ms bound, and the c=256 scaling ratio (4.22×) is over its
4× bound. The shape of the miss is the finding: throughput saturates at ≈950 req/s by
c=8 and stays flat through c=32 (`bench run` chat, 300 requests, no API key), so the
ceiling is a serialized ≈1.0 ms per request rather than the proxy. With API-key
verification on the request path the serialized unit is ≈1.6 ms (635 req/s); both
`Store::verify_api_key` and the usage write go through the store's single `Sql`
connection, so the reader pool in #47 is the suspect, not the HTTP path. Entering
concurrency therefore multiplies latency almost linearly while throughput stays flat,
which is exactly what the c=256 row shows. RSS 126 MB at c=32 is over the 120 MiB bound
and was sampled under load, not idle, so the idle bound is still unmeasured. Harness
caveat: peer agents were compiling on the same host, so absolute numbers deserve a quiet
host rerun before the table is read as a release decision; the direct run stayed 60×
faster than the gateway, so the delta itself is not a client bottleneck.

**2026-12-11, after the baseline — the admission snapshot (ADR 0092).** The eight
serialized store statements on a keyed request were cut to the spend reads plus the
planner's: `verify_api_key`, both `key_team_row` reads, `key_model_target`,
`list_aliases` and `default_model_preset` now come from a 5 s TTL snapshot with explicit
invalidation on every key, team, alias and preset mutation, and `last_used_at` is written
at most once per key per minute instead of once per request. Per-call costs and the full
inventory are in the ADR; `state.authenticate` fell from 96.3 µs p50 (cache miss, one
`verify_api_key`) to 15.3 µs p50 on a hit, measured by the `store_call_costs` probe in
`crates/rrouter-gateway/tests/auth_cache.rs`. **The §6.5 table was re-run afterwards**,
once ADR 0091's reader pool had landed and the tree stopped rebuilding; the rows and the
per-target verdicts are in the block below. The two changes fix different halves of the
same finding, and `planner::plan_with_capacity` is the largest block of per-request store
work still on the path.

**2026-12-11, joined tree — ADR 0091 read pool + ADR 0092 snapshot, measured.** The last
paragraph's re-run, done on the tree with both changes in. Added latency and throughput at
c=32 moved 3.9–8.3×:

| Target (§6.2) | Target | Measured | Verdict |
| --- | --- | --- | --- |
| Added latency, non-stream p50 / p99 | ≤ 2 ms / ≤ 10 ms | 6.5 ms / 32.6 ms | **fails** — 3.2× and 3.3× over; was 45.8 / 125.4 ms |
| Added TTFB, stream p50 / p99 | ≤ 2 ms / ≤ 12 ms | 5.4 ms / 31.4 ms | **fails** — 2.7× and 2.6× over; was 44.7 / 98.3 ms |
| Throughput, non-stream | ≥ 3,000 req/s at p99 ≤ 25 ms, zero errors | 3,616 req/s at p99 33.4 ms, 0 errors | **partly met** — rate clears 3,000 at c=32, the p99 clause does not; target mode is c=64/8 vCPU, not measured there |
| Throughput, stream | ≥ 1,000 streams/s, zero errors | 4,400 streams/s, 0 errors | **met** at c=32 (target mode is c=64) |
| Concurrency scaling | p99 ratio ≤ 4× at c=256, no errors | 6.5× / 13.4× / 33.7× across three runs, 0 errors | **fails**, consistently, though the ratio itself is unmeasurable at host load 32 |
| Memory, idle | ≤ 120 MiB | 31.0 MiB | **met** |
| Memory per stream, stability, startup, shutdown, DB routes, codec | (see rows) | not measured by this run | unmeasured |

Two facts decide where the remaining +6.5 ms comes from, and neither is the store:

1. **The gateway is CPU-bound, not I/O-bound.** `ps -o time=` on the process gives
   0.47 ms CPU per request at c=1 and 1.47 ms at c=8 (40,000-request runs); at c=8 the
   box reaches 4.5–4.9k req/s and the process holds ≈6 of 10 cores. Since 32 concurrent
   requests survive at 3.6k req/s, per-request wall time is `32 / 3616 ≈ 8.9 ms` — Little's
   law, not queueing behind a lock. The removed store round trips therefore bought exactly
   what the numbers show (45.8 → 6.5 ms p50), and the ceiling that remains is per-request
   CPU. CPU per request **tripling** from c=1 to c=8 is the anomaly to chase: real work does
   not grow 3×, so something on the path contends once requests overlap.
2. **The c=256 rows are not a scaling measurement on this host.** Run-to-run drift at
   c=32 was within 1.2× on p50 but 5.2× on p99 (15.8–82.4 ms), and host load hit 32.5
   from peer agents mid-run; §6.1 invalidates a run with >10% drift, so the ratio is
   reported as observed and the row marked unusable. Throughput was flat or down at c=256
   in all three runs (2,053 / 3,034 / 3,582 at c=256 versus 3,616 / 3,859 / 3,477 at c=32),
   which is the same CPU ceiling, not a new failure mode.

Harness notes for the quiet Linux rerun: `scripts/bench.sh` builds its own binaries and
runs at c=32/c=256 only, so the c=64/8 vCPU target modes still need a runner of that shape.
`RROUTER_ACCESS_LOG=false` suppresses the access line but not the per-request
`request:attempt` INFO span, which writes one line per request to `gateway.log` (230,008
lines for 230,000 requests, 0 with `RUST_LOG=warn`); set `RUST_LOG=warn` for bench runs, it
was worth +12% throughput (4,746 → 5,318 req/s at 8k requests) and does not change the
CPU-per-request figure. Both bench JSON sets are under
`$HC_SWARM_DIR/shots/bench-after5` (median of 5) and `bench-after3`.

**2026-12-11, joined tree — ADR 0093 (SQLite contention) + ADR 0094 (planner config
snapshot, access-log gating, non-blocking log writer), measured.** Run on the same macOS
arm64 host (10 vCPU) with `scripts/bench.sh`, release, `RROUTER_ACCESS_LOG=false`, default
`RUST_LOG`, one repeat, 20,000 chat / 8,000 stream requests at c=32 plus a c=256 chat run.
Host load average was 6.4 during the run, so per §6.1 the absolute numbers are
informational and the Linux quiet-host rows are still outstanding.

| Row | Before (ADR 0091+0092, #218) | After (this run) | Change |
| --- | --- | --- | --- |
| direct chat, c=32 | 0.19 ms p50 / 0.81 ms p99, 146.0k req/s | 0.19 ms p50 / 0.38 ms p99, 159.4k req/s | mock unchanged |
| gateway chat, c=32 | 6.7 ms p50 / 33.4 ms p99, 3,616 req/s | 1.27 ms p50 / 4.21 ms p99, 22,405 req/s, 0 errors | **5.3× lower p50, 6.2× more throughput** |
| added latency, chat | +6.5 ms p50 / +32.6 ms p99 | **+1.08 ms p50 / +3.84 ms p99** | 6.0× / 8.5× lower |
| direct stream, c=32 | 0.21 ms (TTFB 0.18 ms) | 0.20 ms (TTFB 0.18 ms), 142.4k streams/s | mock unchanged |
| gateway stream, c=32 | 6.3 ms (TTFB 5.5 ms) / 32.2 ms p99 (TTFB 31.9 ms), 4,400 streams/s | 1.33 ms (TTFB 1.11 ms) / 7.53 ms p99 (TTFB 7.37 ms), 20,746 streams/s, 0 errors | 4.7× lower p50 |
| added TTFB, stream | +5.4 ms p50 / +31.4 ms p99 | **+0.93 ms p50 / +6.92 ms p99** | 5.8× / 4.5× lower |
| gateway chat, c=256 | 72.8 ms p50 / 1,124 ms p99, 2,053 req/s | 10.98 ms p50 / 30.4 ms p99, 20,532 req/s, 0 errors | 6.6× lower p50 |
| scaling p99 ratio c=256/c=32 | 33.7× (unusable at load 32) | 7.21× | still over the 4× bound, but now a real measurement |
| idle RSS | 31.0 MiB | 14.9 MiB at start, 78.4 MiB max under c=32 chat | max still sampled under load |
| **CPU per request, c=1** (`ps -o time=` delta, 50,000 requests) | 0.47 ms | **0.18 ms** | 2.6× lower |
| **CPU per request, c=8** (same method, 50,000 requests) | 1.47 ms | **0.34 ms** | 4.3× lower |
| CPU/request growth c=1→c=8 | 3.1× | 1.9× | contention mostly gone, not entirely |

Against the §6.2 targets, on this host and with these run sizes:

| Target (§6.2) | Target | Measured | Verdict |
| --- | --- | --- | --- |
| Added latency, non-stream p50 / p99 | ≤ 2 ms / ≤ 10 ms | 1.08 ms / 3.84 ms | **met** (was 3.2× / 3.3× over) |
| Added TTFB, stream p50 / p99 | ≤ 2 ms / ≤ 12 ms | 0.93 ms / 6.92 ms | **met** (was 2.7× / 2.6× over) |
| Throughput, non-stream | ≥ 3,000 req/s at p99 ≤ 25 ms, zero errors | 22,405 req/s at p99 4.21 ms, 0 errors | **met** at c=32 (target mode c=64/8 vCPU still unmeasured) |
| Throughput, stream | ≥ 1,000 streams/s, zero errors | 20,746 streams/s, 0 errors | **met** at c=32 |
| Concurrency scaling | p99 ratio ≤ 4× at c=256, no errors | 7.21×, 0 errors | **fails** — over the bound, though no longer unmeasurable |
| Memory, idle | ≤ 120 MiB | 14.9 MiB after start | **met** |
| Memory per stream, stability, startup, shutdown, DB routes, codec | (see rows) | not measured by this run | unmeasured |

What moved, in order of size:

1. **The planner's configuration reads left the request path (ADR 0094).** A warm keyed
   request now issues no `list_connections_scoped`, `list_aliases`, `disabled_models`,
   `list_provider_profiles`, `get_combo`, `model_caps` or `model_costs` statement; they
   come from a generation-keyed `ConfigSnapshot` in `Planner`. Those were seven to nine
   serialized statements per request on the pre-pool connection and remained the largest
   block of store work after ADR 0092. `tests/config_snapshot.rs` asserts the warm path
   rebuilds nothing and that a deleted connection, a retargeted combo and a retargeted
   alias are each visible on the next request.
2. **The per-attempt INFO line is gone when the access log is off.** `bench.sh` sets
   `RROUTER_ACCESS_LOG=false`; before this change the gateway still wrote one `attempt`
   INFO line per request to a synchronous stdout (230,008 lines for 230,000 requests, per
   the paragraph above). That line was formatted and written on the worker thread; at c=32
   it was a serialization point on the terminal/pipe. The gateway log for this run is 6
   lines for 48,000 requests.
3. **Logging no longer writes on the worker thread (ADR 0094).** `logging::writer`
   formats into a line buffer and hands it to a bounded channel drained by one thread;
   a full queue drops lines rather than blocking a request. `RUST_LOG=warn` is therefore
   no longer needed to get full throughput, and the +12% it bought in the previous run is
   now the default behaviour.

The remaining +1.08 ms p50 and the 1.9× CPU growth from c=1 to c=8 are what is left after
those three. Since a warm request now does no configuration SQL, the candidates are the
per-request usage write path (`try_queue_usage` and its writer thread), the auth cache
miss window, and lock contention inside the shared `RwLock`s of the snapshot and the
store's read pool. That is ADR 0093's remaining mem-mutex finding, not a gateway read.

Harness caveat: 20,000 chat requests at 22.4k req/s is a 0.9 s window, so p99 rests on 200
samples and p99.9 is not reported; the c=256 row runs the same 20,000 requests. Rows are
single-run at host load 6.4 and must be re-taken on the quiet Linux runner before they are
read as release numbers. JSON artifacts are under `$HC_SWARM_DIR/shots/bench-r5` (bench
run) and `cpu2-c1.json` / `cpu2-c8.json` (the CPU probe; `ps -o time=` sampled before and
after each 50,000-request run).

---

## 7. Acceptance criteria

### 7.1 Per slice

| Slice | Done when (all must hold) | Proof |
| --- | --- | --- |
| R1.translate | **Landed (#40/#41):** F1, F2, F7, F12 fixed; 35 hardening tests, 9 properties, 6 fuzz targets, ADR 0080. **Still open:** the F13 codec cap (`SseCodec` has no `MAX_FRAME_BYTES`), proptest for `SseCodec`/redactor/request parsers, the decode→encode round trip, and the proxy `reassemble` signature (round 1b, #36/#39) | `cargo test -p rrouter-translate`; `cargo check --manifest-path fuzz/Cargo.toml --bins` |
| R1.dispatch | **Landed (#57/#59):** F3, F4, F6, F9 + the stream-JSON residual; pre-first-byte failover, breaker epoch, first-byte/idle timeouts, 256 KiB first-frame peek, bounded reads; 11 fault tests, ADR 0081. **Still open:** F14 replay/`Retry-After` (round 1b, #63) | `cargo test -p rrouter-router`; `cargo test -p rrouter-gateway`; `cargo clippy --workspace --all-targets -- -D warnings` |
| R1.edge | F5, F8, F11 **not yet landed** (no slice in round 1 owns `proxy.rs`/`main.rs` for these): auth before body/permit, finite default `max_concurrency` (`config.rs` default is still `0` = unlimited), 499 usage row on abort, SIGTERM drain. F9's headers are present in `config.rs` but the round-1 gate does not prove them | `cargo test -p rrouter-gateway` (incl. `reload.rs`); `scripts/verify.sh` steps 7+9 |
| R1.store | **Landed (#56/#58, #214/#215):** F10 — `spawn_blocking` for every statement, bounded 4096-slot writer with 256-op transactions, non-blocking hot-path queue, cache hits off the read path, chunked prune, own-connection `VACUUM INTO`; ADR 0082. Reader pool and `temp_store=MEMORY` on writer and every reader landed in ADR 0091. **Still open:** a writer-rejection metric (#47 residual); shutdown `drain()` is the barrier but nothing asserts it under SIGTERM | `cargo test -p rrouter-store`; `scripts/soak.sh` |
| R1.chaos | **Landed (#54/#55, #63/#64):** `tests/support/chaos.rs` fault catalogue + `tests/chaos.rs` 23 asserting / 3 ignored (`Retry-After` trio, round 1b) + `scripts/soak.sh` (RSS ≤ warm-up + 192 MiB, fd +32, thread +16, usage rows ≥ finished+aborted). **Still open:** the variant-to-test coverage check proposed in §7.1's original draft does not exist, and `soak.sh` is not in any gate lane | `cargo test -p rrouter-gateway --test chaos`; `SOAK_MINUTES=1 SOAK_CONCURRENCY=6 bash scripts/soak.sh` |
| p-quality (this doc) | §2 inventory matches `cargo test --list` counts within 5% (1,538 verified by grep on 2026-12-11); every F1–F15 has a row in §4; §6.5 populated with a baseline and a post-ADR-0091/0092 re-run, each target verdicted | `test -s design/production/VERIFICATION.md` |

### 7.2 Round-1 release gate

1. `./scripts/verify.sh` green on a clean checkout (10/10).
2. Nightly fuzz clean for 7 consecutive days, 10 min/target.
3. 1 h soak with the fault mix: RSS growth ≤ 5% after warm-up, open FDs flat, tokio task
   count back to baseline (+2 tolerance; needs a gauge in `metrics.rs`, which does not
   exist yet, so today the proxy is RSS + fd + thread deltas from `scripts/soak.sh`), `usage rows == requests sent` exactly,
   `sum(budget spend) == sum(tokens × price)` within one token, zero panics, `/health`
   p99 ≤ 10 ms during maintenance.
4. 24 h soak before a release with the same invariants plus SIGHUP every 30 s and one
   `kill -9` mid-run (WAL recovery, no lost rows for completed requests).
5. §6.2 targets met, or the table revised with a dated reason and a follow-up.
6. `scripts/dialect_matrix.py` green for every cell in §5.

### 7.3 What this does not verify

- Real provider behaviour and API drift (a mock cannot notice a provider change). That is
  a maintenance concern outside this document.
- Billing correctness against a provider invoice; only internal arithmetic is asserted.
- Dashboard visual quality beyond the Playwright flows and the surface map.
- Multi-node behaviour: round 1 is single-node (see `PLAN.md`, Deferred).
- Security beyond the tested boundaries: auth-before-body, key redaction, refused binds,
  SSRF policy for `base_url_override`. Penetration-level testing is out of scope.

---

## 8. CI wiring

| Lane | Command | Budget | Blocking |
| --- | --- | --- | --- |
| PR | `./scripts/verify.sh` | ≤ 35 min | yes |
| PR (fast) | `./scripts/verify.sh --quick` | ≤ 12 min | developer loop |
| Nightly | `cargo fuzz run <target> -- -max_total_time=600` for each target | 10 min/target | yes, 7-day clean record |
| Nightly | `scripts/soak.sh --minutes 60` + bench table | ≤ 90 min | tripwire, reports to the board |
| Pre-release | soak 24 h + `bench` full table | 1 day | yes |

`verify.sh` gains exactly two steps when the slices land: the chaos assertion suite is
already inside `cargo test`, and a slow lane (`--soak`) keeps the 1 h run out of the PR
gate.

---

## 9. Dependencies on other owners

| Need | Owner |
| --- | --- |
| A home for `scripts/dialect_matrix.py` (no roster owner) | coordinator |
| `[[bin]] bench` in `crates/rrouter-gateway/Cargo.toml` (no roster owner) | coordinator |
| **F5/F8/F11 have no round-1 slice** that owns `proxy.rs`/`main.rs`: auth-before-body, finite default `max_concurrency`, the 499 abort row and the SIGTERM drain are all still open and unassigned | coordinator |
| `Retry-After` on passthrough 429/503 (the ignored trio in `tests/chaos.rs`) | round 1b |
| `SseCodec` `MAX_FRAME_BYTES` + a criterion bench (F13/F15) | round 1b (rrouter-core is unowned in round 1) |
| An in-flight gauge and a TTFB histogram if soak should read `/metrics` instead of sampling RSS (none exist in `metrics.rs`; `soak.sh` uses RSS/fd/thread deltas instead) | coordinator → an impl slice |
| A scheduled fuzz lane: `fuzz/` has 6 targets and no CI job, corpus or regression file | coordinator |

Resolved since the draft: stream timeouts are wired
(`crates/rrouter-gateway/src/proxy.rs:2825-2826`), the store writer is bounded
(4096 slots, 256 ops per transaction, `crates/rrouter-store/src/writer.rs`), and
`tests/chaos.rs` now asserts 23 faults with driveable config
(`run_tuned` + the `impatient` helper).
