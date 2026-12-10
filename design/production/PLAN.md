# RRouter production plan

Inputs: [core-robustness-audit.md](core-robustness-audit.md) (F1-F13, code-verified) and
[competitor-gap-analysis.md](competitor-gap-analysis.md) (top-15 gaps vs OpenRouter, LiteLLM,
Ollama, OpenCode Zen, Portkey, Bifrost, Helicone, Kong, Cloudflare/Vercel gateways).

Rules for every item: a failing test first (chaos mock, proptest or unit), then the fix,
then review, then the full gate (`scripts/verify.sh`). No comments in code; rationale in an
ADR under `docs/decisions/`. Nothing ships without the gate green.

## Round 1 — core engine robustness (blocks everything else)

| Slice | Findings | Done when |
|---|---|---|
| R1.translate | F1 truncated/failed streams reported as clean stops; F2 unbounded tool-call index allocation; F7 thinking signatures and server_tool_use blocks dropped; F12 parallel tool calls without index collapse | decoders surface an error terminal on truncation/error frames; index capped; signatures and unknown blocks round-trip; proptest never-panic + chunk-boundary invariance for every decoder; cargo-fuzz targets for SSE framer and decoders |
| R1.dispatch | F3 commit at headers instead of first meaningful frame; F4 breaker success on failed streams and stale epoch; F6 no first-byte/idle stream timeout, retry budget only checked before sleeps; F9 unbounded success/error body reads, HTML-200 handling, empty-arguments tool call | error-after-200 before any client byte fails over; breaker records the real outcome with epoch; first-byte and idle timeouts configurable with sane defaults; whole-request deadline spans attempts; bounded reads |
| R1.edge | F5 body read and permit before auth, no read timeouts, unlimited concurrency default; F8 disconnect writes no usage row; F11 shutdown drops usage writes, reload budget mismatch | auth before body/permit; header/body read timeouts; finite default concurrency; usage row always written with a disconnect status; shutdown drains writes |
| R1.store | F10 SQLite on tokio workers behind one mutex, inline cache write, unbounded prune | store calls run on the blocking pool; usage/attempt writes go through a bounded batched writer; prune and backup chunked |
| R1.chaos | test harness | scripted fault mock (stall, truncate, reset, error-after-200, huge frame/body, HTML 200, Retry-After variants) used by every slice; soak script with RSS/task/usage-completeness invariants |

## Round 2 — routing parity (replace OpenRouter / LiteLLM)

Ranked from the gap analysis, each verified against the code before scoping:
1. retry/fallback policy by error class (context-length, content-filter, rate-limit, auth, 5xx)
2. active health probes feeding cooldown and routing order
3. per-request provider preferences (OpenRouter `provider: {order, only, ignore, sort, max_price}`)
4. context-window pre-check with automatic fallback to a larger-context candidate
5. request-level `models` fallback array
6. session/user/tag attribution headers in usage and filters
7. budget-exhausted diversion to a cheaper or local model

## Round 3 — ecosystem (replace Ollama front-ends, OpenCode Zen)

1. native Ollama provider with discovery plus an Ollama-API facade (`/api/chat`, `/api/tags`)
2. broader subscription OAuth coverage (Codex, Gemini CLI, Grok, Kimi, Kiro) where terms allow
3. automatic prompt-cache breakpoints for Anthropic-dialect providers
4. coding-agent setup snippets in the dashboard
5. conditional/percentage routing rules with versions

## Deferred (large, not needed to replace the named tools)

MCP gateway, multi-node clustering, realtime/video, stateful Responses storage, batch execution.
