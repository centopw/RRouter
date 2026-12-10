# Core request engine robustness audit

Scope: the `/v1` request path, end to end. Read-only audit, no source modified.
Method: code reading plus `cargo clippy -W clippy::await_holding_lock` (clean) and a grep of
non-test `unwrap`/`expect`/`panic!`/`unreachable!` in translate, router, core, proxy, state,
redaction and store (3 hits, all benign, see "Already done well").

Files read: `crates/rrouter-gateway/src/{proxy,state,main,config}.rs`,
`crates/rrouter-router/src/{dispatch,stream_dispatch,breaker}.rs`,
`crates/rrouter-translate/src/{lib,openai_chat,anthropic,responses}.rs`,
`crates/rrouter-core/src/{sse,error,types}.rs`, `crates/rrouter-store/src/store.rs`,
ADRs 0008, 0009, 0010, 0016, 0046. The planner (2.5k lines), catalog and the Google CCA and
Qoder translators were only skimmed; no findings are claimed for them.

Severity scale: critical = process death or silent wrong money/data for many users;
high = one bad upstream or client can degrade the whole gateway, or clients get wrong
answers presented as success; medium = real but bounded or needs a specific setup;
low = hygiene.

No critical finding. The two closest are F1 and F2.

---

## Findings

### F1 (high) Truncated or failed upstream streams are delivered to the client as successful completions

Mechanism. Every decoder turns "stream ended" into a normal `Done`.
- `OpenAiChatDecoder::finish` always calls `emit_done` (`crates/rrouter-translate/src/openai_chat.rs:565-571`, `emit_done` at :674-694) and falls back to `FinishReason::Stop` or `ToolCalls`. It never notices a missing `[DONE]`, a missing `finish_reason`, or a cut-off tool-call argument string.
- `AnthropicDecoder::finish` does the same (`anthropic.rs:547-553`, `emit_done` ~:700-717), so a connection reset before `message_stop` looks like `end_turn`.
- `ResponsesDecoder` is worse. `response.failed` and `error` events become `Done{reason: Other}` and the error message is thrown away (`responses.rs:713-716`). `finish` also calls `emit_done` (:607-612).
- `OpenAiChatDecoder::frame` swallows unparsable JSON (`openai_chat.rs:583-586`) and `chunk()` has no handling for a `{"error": ...}` payload frame. Many OpenAI-compatible providers send exactly that mid-stream on overload or quota exhaustion. The result is an empty or partial reply, `finish_reason: stop`, status 200 in the usage row, usage 0.

Impact. An agent client receives a half-written tool call (`{"path": "/etc/` ...) with a clean stop, or an empty answer, and acts on it. Usage and status are recorded as 200, and the breaker records a success (F4). The existing test `a_stream_without_a_terminal_frame_still_flushes_the_redacted_tail` (`tests/proxy.rs:8704`) pins the tolerant behaviour for the redaction tail, so the fix has to keep the flush but add an error or "incomplete" signal.

Repro tests that fail today.
1. Upstream sends `data: {"choices":[{"delta":{"content":"hi"}}]}\n\n` and closes the TCP connection. Expect the client to see an error frame or an abnormal end and the usage row to carry an error or `status != 200`. Today it gets `finish_reason:"stop"` plus `[DONE]`.
2. OpenAI upstream sends `data: {"error":{"message":"overloaded"}}\n\n` after one content chunk. Expect an error frame. Today it is ignored.
3. Responses upstream sends `event: response.failed` with a message. Expect that message in the client error. Today it is `Done(Other)`.
4. Tool call cut mid-arguments then EOF. Expect an error, not `tool_calls`.

Fix direction. Add `Truncated` handling to `finish()`: if no terminal event was seen and a tool call is open or no finish reason was seen, return `Err(Error::Transport("upstream stream ended before completion"))`. Decode `error` payload frames and `response.failed` into `Error::Upstream` with the provider payload, so existing `err.refusal()` classification (ADR 0011) works on them. Keep the malformed-JSON skip for non-error frames, but count it in a metric.

### F2 (high) Attacker-controlled `index` fields allocate unbounded memory: any upstream can abort the process

Mechanism. Upstream-supplied `u32` indices size a `Vec` with `resize`.
- `openai_chat.rs:633-636`: `self.slots.resize_with(idx + 1, CallSlot::default)` with `idx` straight from `tool_calls[].index`.
- `anthropic.rs:625-634`: `self.blocks.resize_with(slot + 1, ...)` from `content_block_start.index`.
- `anthropic.rs:850-852`: encoder `tool_blocks.resize(slot + 1, u32::MAX)`.
- `responses.rs:868-871`: encoder `tools.resize_with(slot + 1, ...)`. The OpenAI decoder forwards the raw upstream index into `ToolCallStart`, so this one is reachable too.

`opt_u32` caps at `u32::MAX` (`lib.rs:188-192`), so a single frame with `"index": 4000000000` requests hundreds of GB. Rust turns a failed allocation into an abort of the whole gateway, not a per-request panic, so every in-flight request on every key dies. There is also no `CatchPanicLayer` (no hit in `lib.rs` or `main.rs`), so a panic in a handler also kills only that connection with no response and no usage row.

Impact. A malicious or buggy provider, or any user-configured custom `base_url_override`, can crash the gateway with one frame. Even an index of a few million costs hundreds of MB per request.

Repro (unit, translate crate). Feed `OpenAiChatDecoder` one frame `{"choices":[{"delta":{"tool_calls":[{"index":4000000000,"id":"a","function":{"name":"x","arguments":"{}"}}]}}]}` and assert `push` returns `Err` or bounded events and the process does not allocate more than a few MB. Same for Anthropic `content_block_start` with `index: 4294967295`.

Fix direction. Map upstream indices to dense local slots with a small `Vec<(upstream_index, local)>` or `HashMap`, and cap distinct tool calls and blocks per response (for example 256, error beyond). One shared helper used by all four sites.

### F3 (high) 200-OK headers commit the stream; an error event before the first content byte is never retried or failed over

Mechanism. ADR 0009 says "Streaming commits at the first body byte" and "a failure from `open` before any byte is retryable". The code commits at response headers. `open_stream_inner` returns `Ok(OpenStream{resp.bytes_stream()})` as soon as `attempt_response` returns a 2xx (`proxy.rs:3976-4040`), and `run_streaming` returns `Ok` at that point and wraps it in `Committed` (`stream_dispatch.rs:42-55`). Only Qoder peeks at the first line (`qoder_stream`, `proxy.rs:307-340`). Anthropic and several OpenAI-compatible providers answer `200` and then emit `event: error` (`overloaded_error`) or just close, before any content. That is exactly the failure fallback is supposed to absorb, and the client has not received a byte yet, because `Wire` only emits after the decoder produces events.

The existing test `a_streamed_error_frame_retires_the_account` (`tests/proxy.rs:1270`) asserts the 200 was already sent, so the current behaviour is pinned, but the ADR text and the code disagree.

Repro. Two candidates in a combo. First mock replies `200 text/event-stream` with `event: error\ndata: {"type":"error","error":{"type":"overloaded_error"}}` then closes; second is healthy. Expect the client to get the second candidate's answer. Today it gets the error frame.

Fix direction. In `open_stream_inner`, peek until the first decoded event (generalise the Qoder peek, bounded by bytes and a first-byte timeout, see F6). If that first event is an error or EOF, return `Err` so `run_streaming` retries or falls over. Replay the peeked bytes in front of the rest.

### F4 (high) Breaker is told "success" for streams that die mid-flight, and a stale success can close a re-tripped breaker

Mechanism.
- `Committed` records success in `Drop` and on `None` (`stream_dispatch.rs:107-125`), unless it itself saw an `Err` from the byte stream (:150-157). Errors produced by the decoder (malformed protocol, `error` frame, translation failure, guardrail block) happen above it in `Wire`. `Wire` sets `failed`, stops polling, and `ResponseStream` is dropped, which drops `Committed`, which records success. Only account refusals reach the breaker (`ResponseStream::commit`, `proxy.rs:4973-4995`).
- `Breaker::record_success` unconditionally sets `Closed` and zeroes counters regardless of epoch or whether the success belongs to the current episode (`breaker.rs:175-181`). A five-minute stream that started before the breaker tripped will, when it ends, close the breaker and wipe `consecutive_failures` and `rate_limit_strikes`. Same for a hedged leg.
- Non-retryable errors (including `Error::Json` from a 200 with an HTML body, F9) also take `record_success_for` (`dispatch.rs` `run_remaining`, `stream_dispatch.rs:57-63`).

Impact. An account that returns 200 then an in-stream overload every time never trips the breaker.

Repro (router crate). Open a `Committed` over a stream that yields one chunk, then drop it (simulating a decoder-level failure) after the breaker has been tripped by three real failures; assert the breaker stays open. Second: `record_success` on a ticket from an older epoch must not close an `Open` state.

Fix direction. Have `Wire` report a verdict (`Ok`, `Failed(status)`, `ClientGone`) through a small shared cell the `Committed` reads on drop. Make success epoch-aware: only close when the entry is `Closed` or the ticket's epoch matches the current half-open episode.

### F5 (high) Pre-auth memory and permit exhaustion: 64 MiB body cap before authentication, no read timeout, concurrency cap off by default

Mechanism.
- `proxy()` takes a concurrency permit first and then reads the body with `axum::body::to_bytes(body, MAX_BODY_BYTES)` where `MAX_BODY_BYTES = 64 MiB` (`proxy.rs:34`, :515), before `authenticate` runs (`handle`, :1770). Same in `embeddings` (:544), `special` (:622) and `passthrough` (:903).
- There is no body-read timeout, no `TimeoutLayer`, and no header-read timeout configured (no hit in `lib.rs`/`main.rs`). A client that sends one byte per minute holds the permit and up to 64 MiB of buffer indefinitely.
- Default `max_concurrency` is `0`, meaning unlimited (`config.rs:1415`, `state.rs` `concurrency_for`). So by default the cap that ADR 0008 §1 relies on does not exist. When an operator does set a cap, unauthenticated slow-body connections can fill every permit (the permit is taken before auth) and starve real users.
- Usage rows are deliberately not written for unauthenticated requests (ADR 0008 §4), so none of this is visible in the usage table.

Repro. Open N sockets, each sends the request line and headers with `Content-Length: 67108864` plus a trickle of bytes. With `max_concurrency=2`, the third request from a valid key gets 503. Memory test: 50 concurrent 60 MiB uploads, watch RSS.

Fix direction. Tighter default body limit (for example 8 to 16 MiB, per-route override for audio/files), a total body-read deadline, a header-read timeout, a small separate pre-auth limit, and a sane non-zero default for `max_concurrency`.

### F6 (high) No idle or first-byte timeout on streams; whole-request timeout both kills long streams and is not clamped to the retry budget

Mechanism.
- Each send uses `RequestBuilder::timeout(request_timeout)` (`proxy.rs:3678-3682`, default 600 s, `config.rs:1408`). In reqwest that timer covers connect through the end of the response body. A legitimate reasoning stream longer than 10 minutes is cut with a transport error. A stalled stream (slow-loris after first byte) is cut only after the remainder of 600 s, holding its permit, buffers and connection the whole time.
- `Wire::poll_next` has no per-chunk timer (`proxy.rs:4908-4950`). Nothing distinguishes "model thinking" from "dead socket".
- The retry `budget` is `request_timeout_secs` (`state.rs:105-113`) but `within_budget` is only consulted before a backoff sleep (`dispatch.rs` `retry_wait`). Each attempt may itself take the full 600 s. Worst case with `max_attempts=4`: 4 x 600 s = 40 minutes of client wait, double-billed if upstream did process the request. The deadline is also never passed to `post_with_fallback`, so an attempt cannot be shortened to the remaining budget.
- Request timeout changes on reload (`config.rs:422`) but the dispatcher's `budget` is fixed at startup (F11).

Repro. Mock replies headers and one chunk, then sleeps 30 s. With an idle timeout of 5 s the client should see a terminal error well before 30 s. Today the request lasts until the mock resumes or 600 s. Second: mock accepts and never answers; with `request_timeout_secs=2, max_attempts=4` total time should be about 2 s plus backoff, but is about 8 s.

Fix direction. `connect_timeout` plus first-byte timeout plus per-chunk idle timeout (a `tokio_stream` `timeout` adapter on `bytes_stream`), no total timeout on streams (or a much larger one). Pass `min(remaining_budget, attempt_timeout)` into each attempt. Count idle timeout as a retryable failure only before first byte.

### F7 (high) Anthropic thinking signatures and non-text blocks are lost when streaming through the canonical model

Mechanism. All chat streams, including Anthropic to Anthropic, go decoder, canonical events, encoder (`Wire`, `proxy.rs:4720-4750`). There is no byte-passthrough for same-dialect streams (only `same_dialect_body` for the request, `proxy.rs:2578`). The decoder's `content_block_delta` match drops `signature_delta` (`anthropic.rs:640-665`, `_ => {}`; `grep signature_delta` finds nothing in the repo) and `content_block_start` for `server_tool_use`, `web_search_tool_result`, `mcp_tool_use` and the like becomes `BlockKind::Other`, which discards its deltas. The encoder writes `"signature": ""` for thinking blocks (`anthropic.rs:830`).

Impact. With extended thinking plus tool use, the client must replay the assistant's thinking block with its signature on the next turn. A gateway that emits an empty signature makes Anthropic reject the follow-up request with 400. Claude Code style multi-turn tool loops with thinking enabled break when routed through the streaming path. Parallel to this, `Reasoning` signatures exist in the canonical request side (`anthropic.rs:141,328-338`) so the non-streaming path round-trips, but the streaming path cannot.

Repro. Anthropic mock streams `thinking_delta` then `signature_delta` `{"signature":"sig-abc"}`; assert the client-visible stream contains a `signature_delta` with `sig-abc`. Fails today.

Fix direction. Add a `ReasoningSignature(String)` stream event (or carry it on `ReasoningDelta`); encode it for Anthropic inbound and keep it for the reassembly path (`reassemble` currently hard-codes `signature: None`, `proxy.rs:2507`). Either carry unknown blocks as opaque events or take a raw-passthrough fast path when inbound dialect equals upstream dialect and no guardrail or redaction is active.

### F8 (medium) A client that disconnects during a non-streaming request leaves no usage row and no spend

Mechanism. For `stream:false`, `record_once` runs only after the whole upstream response has been read and assembled (`proxy.rs:2093-2120`, `complete_traced` :2330-2385). If the client drops the connection, hyper drops the handler future: reqwest cancels the upstream request (good), `AttemptAbort::drop` writes a 499 attempt row (`proxy.rs:4061-4082`), but there is no `Drop` on `RequestTrace` (the only `impl Drop` in the file are `CaptureBody`, `AttemptAbort`, `ResponseStream`), so `fail_at` and the usage row are never written, `budget_hold` is dropped without spending, and tokens the provider already generated and billed are unaccounted. Streaming requests are fine (`ResponseStream::drop` commits, `proxy.rs:5059-5063`), but they record `status: 200` and `usage: None` -> zero tokens for a disconnected stream, even though the provider billed for generated output (`commit(false)` only logs at debug).

Repro. Slow mock (10 s), client aborts after 1 s; assert a usage row exists for the request id with status 499 (or a distinct "client closed" marker). Today none. Streaming: client reads one chunk and drops; assert the row has status 499 and estimated output tokens (> 0).

Fix direction. A `RequestGuard` with `Drop` that writes the failure/499 usage row if nothing was recorded (an `AtomicBool recorded` set by `record_once`/`fail_at`). For disconnected streams, record `status=499` and an estimated token count from bytes relayed.

### F9 (medium) Non-streaming upstream response handling: unbounded buffers, malformed 200 bodies, no-argument tool calls

- Unbounded reads. `resp.bytes().await` on success (`proxy.rs:3963`, also :826, :834, :1221, :1280, :1288, :5383, :5565) and on error bodies (`:3700`, truncated to `MAX_ERROR_BODY = 4096` only after the full read, `proxy.rs:35,2798`). reqwest is built with `gzip`, so a small compressed body expands unboundedly. A hostile or broken upstream can OOM the process. Fix: read through `bytes_stream` with a cap (success: configurable, for example 32 MiB; error: 64 KiB).
- Malformed 200. `serde_json::from_slice(&bytes)?` in `send_once_inner` (`proxy.rs:3965`) maps to `Error::Json` -> 502, which `is_retryable_upstream` treats as non-retryable (`rrouter-core/src/error.rs:129-141`, `Json` falls in `_ => false`). A CDN or captive-portal HTML page returned with 200 is surfaced to the client as a 502 with no fallback and also counted as breaker success (F4). It should be a retryable upstream failure.
- Wrong content-type in stream mode. `open_stream_inner` only special-cases `application/json` for OpenAI and CCA (`proxy.rs:4009-4036`). `text/html` or anything else is fed to the SSE decoder, finds no frames, and F1 turns it into an empty successful completion.
- No-argument tool calls. `reassemble` does `serde_json::from_str(&args)` on the concatenated argument string (`proxy.rs:2514-2520`). A tool call whose provider streams no argument deltas, or `""`, fails the entire request with `Translation: invalid JSON arguments`, after the upstream already billed it and with its usage dropped. Default empty to `{}`.

Repro tests: (a) mock returns 200 with 50 MB of zeros gzip-encoded, assert RSS stays bounded and request fails with 502; (b) 200 `text/html` body, assert fallback to the second candidate; (c) streaming tool call with `name` and no arguments, `stream:false` client, assert success with `input: {}`.

### F10 (medium) SQLite is on the request path, behind one global mutex, with blocking calls inside async tasks

Mechanism.
- One `rusqlite::Connection` under a `std::sync::Mutex` (`store.rs:879-881`, ADR 0046 §2). The ADR says calls run with `block_in_place`; `grep block_in_place` over `crates/` returns nothing, so the claim is stale. Every store call is a synchronous SQLite call executed directly on a tokio worker thread, holding the mutex.
- Per-request reads before the first upstream byte: `verify_api_key` (`store.rs:1669`), `mapped_model`, `get_combo`/`alias_target` (`proxy.rs:345-362`), planner connection and quota reads, `cache_get`, `published_efforts_for`, `is_chat_only_free_model`, and so on. Each serialises on the mutex.
- `cache_get` is a read plus a write (`UPDATE ... hits = hits + 1`, `store.rs:3582-3586`) and `cache_put` plus eviction run inline before the response is returned (`proxy.rs:2137-2160`). Semantic cache: `semantic_cache_scan` loads up to `SEMANTIC_SCAN_LIMIT` embedding blobs and the cosine loop runs on the handler's worker thread (`proxy.rs:1962-1990`).
- Maintenance holds the same mutex for the whole statement: `VACUUM INTO` (`store.rs:4536`), unbounded `DELETE FROM usage WHERE ts < ?` (`store.rs:4476-4480`), `PRAGMA optimize`. During a retention sweep or backup every `/v1` request blocks, and on a small runtime all workers can end up parked on the mutex (the mutex wait is a thread block, not an await).
- Writes are not on the response path: usage, attempt and latency rows go through `tokio::spawn` (`spawn_record` `proxy.rs:5222-5250`, `spawn_attempt` :4672, `spawn_latency` :4611). That is the right shape, but the spawned tasks are unbounded (one per request, each holding a `UsageRecord`), so when SQLite stalls (5 s busy timeout, `store.rs:869`, WAL checkpoint, backup) tasks and memory pile up with no back-pressure and no batching. They also each take the same mutex and block a worker thread.
- `next_combo_start` (`store.rs:3197`) is an `IMMEDIATE` write transaction, but the gateway does not call it (round-robin uses `affinity_of % count`, `proxy.rs:364-384`); no per-request hot-path write was found there.

Repro. Test with `tokio::runtime::Builder::new_multi_thread().worker_threads(2)`: hold `store.conn()` from a helper thread for 3 s (or run `backup_to` on a large DB) while firing 20 requests against a mock; assert `/healthz`-style responses (no DB) still answer and that p99 of DB-free routes stays small. Today all workers can park.

Fix direction. A dedicated store thread or `spawn_blocking` plus a pool of read-only WAL connections for the hot reads; a single writer task fed by a bounded `mpsc` that batches usage and attempt inserts into one transaction; chunked prunes (`DELETE ... LIMIT`) and `VACUUM INTO` on its own connection. Cache the key, combo and alias lookups with a short TTL invalidated by the admin API.

### F11 (medium) Shutdown loses in-flight accounting; reload does not reach the dispatcher

- Shutdown. After the grace period expires `serve_until_shutdown` returns `Ok(())` and `main` returns; the runtime is then dropped (`main.rs:503-508`, `670-700`). Disconnects forced by the exit run `ResponseStream::drop` -> `spawn_record` (`proxy.rs:5222`), but those spawned tasks are cancelled with the runtime, so the usage rows for exactly the streams that were cut off are lost. Even on a clean exit the last few `tokio::spawn`ed usage, attempt and refusal writes are not awaited. There is no `TaskTracker`/join of record tasks. Repro: stream with a slow mock, send SIGTERM with `shutdown_grace_secs=1`, assert a usage row exists after restart.
- Reload. `apply_reload` only re-syncs the concurrency semaphore (`state.rs:378-384`). `max_attempts`, `retry_*`, `hedge_ms` are baked into the `Dispatcher` at construction (`state.rs:105-113`) and the reloadable list (`config.rs:345-380`) does not contain them, which is consistent, but `request_timeout_secs` IS reloadable while the dispatcher's retry `budget` copies it at startup. After a reload the per-attempt timeout and the retry budget disagree.
- Reloading `max_concurrency` swaps in a fresh `Semaphore` (`state.rs:379-383`); permits held by in-flight requests belong to the old semaphore, so right after a reload the gateway can briefly admit up to old-in-flight plus new-cap requests.
- The breaker, free-mode rotation and cooldowns are in-memory only; a restart forgets that an account was benched, so a deploy during an incident re-hammers dead accounts for a full failure cycle.

### F12 (medium) Parallel tool calls without `index` collapse into one call

Mechanism. `OpenAiChatDecoder::chunk` takes `index = opt_u32(call,"index").unwrap_or(pos)` where `pos` is the position inside this chunk's `tool_calls` array (`openai_chat.rs:622-648`). Providers that omit `index` and send each parallel call in its own chunk all land on slot 0. A new `id` simply overwrites `slot.id` (:638-640), the name is appended (`slot.name.push_str`, :641-643), `started` is already true so no second `ToolCallStart` is emitted, and the arguments of both calls concatenate. Result: one tool call named `get_weatherget_time` with arguments `{...}{...}`, and a `reassemble` JSON parse error on the non-stream path.

Repro (translate unit test). Two chunks, each `tool_calls:[{"id":"a","function":{"name":"f","arguments":"{}"}}]` / `[{"id":"b","function":{"name":"g","arguments":"{}"}}]` with no index; expect two `ToolCallStart` events. Today one.

Fix direction. When a chunk carries a non-empty `id` that differs from the open slot's id, allocate a new slot (id change means a new call). Name fragments should replace, not append, when a call is already started with a different id.

### F13 (medium) SSE framer: unbounded buffer, quadratic rescan, lossy edge cases

`SseCodec` (`rrouter-core/src/sse.rs`):
- No maximum frame or buffer size: `push` extends `BytesMut` forever (:27-29). An upstream that streams data without a blank line grows memory without bound. `Wire` has no cap either.
- `find_frame_end` restarts at offset 0 on every `next_frame` call (:70-80), and `push` is called per network chunk, so a single large frame delivered in small chunks costs O(n^2) byte comparisons (a 10 MB frame in 8 KB chunks is about 6 G comparisons) on the async worker.
- Bare `\r` line endings (valid in the SSE spec) never terminate a frame; a `\n\r\n` mixed separator is also not recognised.
- `String::from_utf8_lossy` silently replaces invalid bytes in the middle of JSON strings; acceptable but should be counted.
- `Wire` merges every event batch with `join()`, copying the accumulated buffer each time (`proxy.rs:4896-4905`); not a correctness issue, a CPU one for large batches.

Repro (property test): feed a 5 MB single `data:` line in 1-byte chunks, assert `push` total time is below a bound, and that a cap error is returned past, say, 4 MiB. Fix direction: keep a scan offset, enforce `MAX_FRAME_BYTES` returning `Error::Translation`.

### F14 (medium) Retry semantics: replay of billable work and weak `Retry-After` handling

- `is_retryable_upstream` includes `408, 409, 425, 401, 403` and every `Transport`/`Timeout` (`error.rs:129-141`). A `Timeout`/`Transport` error after the request body was fully sent is retried on the same candidate and then on the next one, with no check that the first attempt had not already been accepted and billed upstream (no idempotency key is sent). Requests with expensive generations (long outputs, reasoning) can be paid for twice or four times. At minimum a read-timeout after headers were received should not be retried against a metered provider without a flag.
- A `Retry-After` larger than `retry.max` is capped at 5 s and the same candidate is retried anyway (`dispatch.rs` `RetryPolicy::delay`: `jittered.min(wait).min(self.max)`). A `503` with `Retry-After: 120` is hit again after 5 s. The breaker then opens for the fixed `OPEN_SERVER_ERROR` 30 s for non-429 statuses and ignores the header (`breaker.rs:267-278`). Only 429 honours it.
- 429 is deliberately not retried on the same candidate (good), but `record_failure_for(429)` is model-scoped and only calls `record_rate_limit_answered` for the connection (`breaker.rs:214-230`); an account-level 429 (quota) will walk through every model of the account, one request at a time, each burning an attempt, until all models are individually benched.
- Jitter comes from `SystemTime` nanoseconds mod 10000 (`dispatch.rs:56-61`); two requests in the same microsecond tick get identical delays (minor; documented trade-off in ADR 0009 §3).
- Hedging: the loser leg is dropped when the winner returns. The upstream request is cancelled client-side but may still bill; no usage row is written for it (an attempt row with 499 only). Opt-in, so low priority.

### F15 (low) Misc

- Breaker maps `entries` and `model_entries` are never evicted (`breaker.rs`); deleted connections leave entries (tiny).
- `StreamRedactor` carry can grow when a span begins at offset 0 and keeps extending (long digit or base64-looking run): `cut` stays 0, the carry accumulates, and `candidates()` rescans the whole carry on every delta, O(n^2) (`redaction.rs:146-182`).
- `capture_text`/`CaptureBody` buffer is capped at 64 KiB (good) but each capture spawns an unbounded `tokio::spawn` DB write (`proxy.rs:154-170`).
- `fail_at` returns early without a usage row for unauthenticated failures (ADR 0008 §4, intended).
- HTTP/2 to upstreams is not enabled (`Cargo.toml:43`: reqwest without `http2`), so there are no HTTP/2 reset semantics to handle, but every concurrent stream costs a connection and a TLS handshake pool slot; worth a conscious decision.
- `AttemptAbort` marks aborted attempts 499 with "hedged loser or client disconnect"; the two cases are indistinguishable in the attempt trail.

---

## Already done well (do not redo)

- No locks held across awaits: `cargo clippy -W clippy::await_holding_lock` over router, translate, gateway and store is clean. All `std::sync::Mutex` uses recover from poison (`unwrap_or_else(|e| e.into_inner())`).
- Panic hygiene: across translate, router, core, proxy, state, redaction and store non-test code there are only 3 `expect`/`unreachable!` (`google_cca.rs:600` handled-above arm, `proxy.rs:2917` JSON string serialisation, `store.rs:2699` just-initialised object). No indexing on untrusted data was found apart from the index-driven `resize` in F2 (all other slices are guarded by `is_char_boundary`, `valid_up_to`, or length checks, e.g. `capture_text`, `upstream_error`, `StreamRedactor`).
- Cancellation hygiene: `ProbeClaim` releases half-open probes on drop with an epoch check, so cancelled requests do not park an account (tests in `dispatch.rs`); `AttemptAbort` writes an attempt row on drop; `Committed` and `ResponseStream` settle on drop; dropping `Wire`/`Committed` drops the reqwest stream, which cancels the upstream.
- Streaming accounting on the happy and mid-stream-failure paths: usage is recorded exactly once through `ResponseStream::commit` (`take()` guard), both on completion and on client disconnect, off the response path via `spawn_record`, with the budget hold carried into the task.
- Back-pressure is pull-based end to end: `Wire` only polls upstream when axum polls the body, so a slow client slows the upstream read instead of buffering (the only buffers are the codec and the redactor carry, see F13 and F15).
- Concurrency permit is owned by the streamed body and released on end or disconnect (`PendingRecord._permit`, `hold_slot`); overload answers 503 without queueing.
- One config snapshot per request (`Arc<Config>` from `config.load()`), so a reload cannot tear a request.
- Retry design: single send budget (`max_attempts`) shared by retries and fallbacks, bounded `attempts` (`MAX_RETRY_ATTEMPTS`), backoff abandoned instead of overrunning the headers deadline, 429 never retried on the same account, hedge limited to one extra send inside the budget, probe claims taken immediately before the attempt.
- Error body handling: truncated to 4096 bytes on a char boundary before it goes into the `Error` (the read itself is unbounded, see F9).
- Request body capped (64 MiB, see F5 for the value) and invalid UTF-8 in request bodies is rejected by `serde_json::from_slice`.
- Anthropic decoder already surfaces top-level `error` payloads as errors (`anthropic.rs:560-562`); extend that pattern to the other two decoders (F1).
- Secrets: capture redacts `authorization`, `x-api-key`, `cookie` headers; PII stream redaction is carry-based and char-boundary safe.
- Existing test infrastructure worth reusing: the gateway integration `Mock` with `MockReply::Sse(vec![SseStep{wire, await_gate}])` and `reject_bearer` in `crates/rrouter-gateway/tests/proxy.rs`, plus `tests/support`.

---

## Test hardening plan

Current state: no `proptest`, `quickcheck`, `arbitrary` or `cargo-fuzz` dependency anywhere (`grep` of all `Cargo.toml` and no `fuzz/` directory). Translator and SSE tests are example-based. The gateway integration suite is large (186 `#[tokio::test]` in `tests/proxy.rs`) and already has a scriptable SSE mock with gates, but no fault injection (resets, stalls, truncation, malformed frames, giant frames).

### 1. Property tests (proptest), in-crate, run in normal `cargo test`

Add `proptest` as a dev-dependency of `rrouter-core` and `rrouter-translate` only.

| Target | Property |
| --- | --- |
| `SseCodec` | For any list of valid frames and any partition of the serialised bytes into chunks (including 1-byte chunks, `\r\n`, `\n`, split UTF-8 sequences), the decoded frame list equals the one decoded from a single chunk. Never panics on arbitrary bytes. Bounded memory after a cap is added (F13). |
| Each decoder (`OpenAiChatDecoder`, `AnthropicDecoder`, `ResponsesDecoder`, `GoogleCcaDecoder`, `QoderAgentDecoder`) | Arbitrary `Vec<u8>` chunks never panic; events for a valid stream are chunk-boundary invariant; total allocated size stays below a bound for any index value (catches F2); a stream truncated at any byte offset yields either `Err` or events that end in a terminal marker that says "incomplete" (catches F1 once fixed). |
| decoder to encoder round trip | For a generated canonical event sequence (text, reasoning, N parallel tool calls with unique ids, usage) encoded by `StreamEncoder(d)` then decoded by `StreamDecoder(d)`, text, tool ids/names/args (as JSON), finish reason and usage are preserved, for all three dialects. Also compare reassembled stream versus `parse_response` of the equivalent non-stream body. |
| `parse_request`/`build_*` | Arbitrary `serde_json::Value` never panics; `parse_request(d, build_request(d, canonical)) == canonical` for generated canonicals; tool-call ids survive request to response to request across all dialect pairs. |
| `Breaker` | Random interleavings of `claim`, `record_success`, `record_failure`, `release_probe` with stale tickets: never more than `probes` outstanding half-open claims, a stale success never closes a newer open episode (F4), time never goes backwards. |
| `RetryPolicy::delay` / `retry_wait` | Result is always `<= max`, monotone in retry index before jitter, never exceeds the remaining deadline. |
| `StreamRedactor` | Output is chunk-boundary invariant and equals whole-string redaction; carry length bounded. |

### 2. Fuzzing (cargo-fuzz, nightly, CI nightly job not PR gate)

Create `fuzz/` with targets that call the same entry points as the property tests: `sse_codec`, `decode_openai`, `decode_anthropic`, `decode_responses`, `decode_cca`, `parse_request_{openai,anthropic,responses}`, `stream_redactor`, `upstream_error_body`. Seed corpora from `crates/rrouter-gateway/tests/fixtures` and the SSE strings in existing tests. Add a structure-aware target using `arbitrary` that generates sequences of well-formed-but-adversarial frames (huge `index`, repeated ids, missing `index`, negative or huge usage numbers, deeply nested JSON) so the fuzzer reaches the decoders' state machines rather than stalling on JSON syntax. Run with `-rss_limit_mb=512` so F2 is found immediately.

### 3. Chaos mock upstream for integration tests

Extend the existing gateway test `Mock` (do not add a second harness) with a `Chaos` reply script, each variant a deterministic scenario:

- `Stall { after_bytes, for }` (slow-loris after first byte), `StallBeforeHeaders`.
- `Truncate { after_bytes }` (clean FIN), `Reset { after_bytes }` (RST via `SO_LINGER 0`), `HttpErrorAfterHeaders` (200 then `event: error`).
- `MalformedFrame { at }`, `ErrorPayloadFrame`, `HugeFrame { bytes }` (no terminator), `HugeBody { bytes, gzip }`, `HugeErrorBody`.
- `WrongContentType("text/html")`, `Gzip` with corrupt trailer, `ChunkedBadFraming`.
- `Slow { bytes_per_sec }` for slow-reader/back-pressure; a client-side counterpart that reads one byte per 100 ms to verify upstream reads are throttled and memory stays flat.
- `RetryAfter { value: secs | http-date | huge }`, `Status(n)` sequences like `[503, 503, 200]` to count upstream sends exactly (assert no retry storm: sends are at most `max_attempts`, and no more than one extra for a hedge).
- Hooks to count open connections and cancelled requests, so tests assert the upstream is cancelled when the client disconnects.

Scenarios to assert, each tied to a finding: F1 (truncate, error frame, response.failed), F2 (huge index with an RSS or allocator-limit guard, run in a subprocess), F3 (200 then error with a healthy second candidate), F4 (breaker state after chaos streams), F6 (stall with idle timeout, total time with timeouts and retries), F8 (client abort with usage row check, both modes), F9 (huge or compressed body, HTML 200, no-arg tool call), F11 (SIGTERM with in-flight stream, usage row survives), F12 (indexless parallel tool calls).

Also add a `tokio::time::pause()`-based variant for the retry, breaker and hedge timing assertions so they run in milliseconds and without flakes.

### 4. Soak and load test

- Harness: a `rrouter-loadtest` bin (or a `scripts/soak.sh` driving `oha`/`k6`, whichever is already acceptable to the project) against the chaos mock behind a real gateway process with a file-backed SQLite DB.
- Profile: 200 concurrent streams (mean 20 s, 5% stall, 3% truncate, 2% mid-stream error), 100 rps non-stream, 5% client aborts at random points, 1% oversized bodies, one key with a budget, one combo with 3 candidates, hedge on. Run 1 hour in CI nightly, 24 hours before a release.
- Invariants checked at the end and continuously (scrape `/metrics`): RSS and open FDs flat after warm-up (no leak from F8/F10 spawned tasks); `tokio` task count returns to baseline (enable `tokio-metrics` or `console` in the soak build); `sum(usage rows) == requests sent` (no lost rows, including aborted ones); budget spend equals the sum of recorded tokens; breaker state transitions are explainable; p99 latency of a DB-free route (health) stays flat while the usage retention sweep and `VACUUM INTO` backup run (catches F10).
- Fault schedule during the run: SIGHUP reload every 30 s toggling `max_concurrency` and `strategy`; SIGTERM at the end with 10 s grace and a check that every in-flight request has a usage row after restart (F11); kill -9 once and verify WAL recovery plus that the breaker cold-start does not hammer a known-bad account (F11).
- Add a `cargo bench`/criterion micro-benchmark for `SseCodec` and the decoders with 1-byte and 8 KB chunking to guard the F13 quadratic case.

### Suggested order of work

1. F2 (index allocation) and F13 (frame cap): small, self-contained, proptest/fuzz first, high blast radius.
2. F1, F3, F4 (stream verdicts): one design, a shared "stream outcome" plumbed from decoders through `Wire` to `Committed` and the breaker; enables the first-event peek.
3. F5 and F6 (limits and timeouts), F9 (bounded reads).
4. F8 and F11 (accounting guarantees: request guard, tracked record tasks).
5. F7 (signature passthrough), F12.
6. F10 (store thread and batching) with the soak test as the acceptance gate.
