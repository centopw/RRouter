# Feature matrix: RRouter against the gateways it must match or replace

Inputs: [competitor-gap-analysis.md](competitor-gap-analysis.md) (competitor facts, pages fetched
2026-12-10), [core-robustness-audit.md](core-robustness-audit.md) (F1-F15),
[PLAN.md](PLAN.md) (rounds and slices), [ARCHITECTURE.md](ARCHITECTURE.md) (target state),
`docs/ROADMAP.md` and `docs/CONFIG.md` (claims only). Every RRouter cell below was read from
the code at `0.41.0` on 2026-12-11; a doc claim that the code contradicts is corrected in §2.

## 1. How to read this

- **Status** — `S` shipped, `P` partial, `M` missing, `—` not offered / not applicable.
- **RRouter cells** carry the verifying file and symbol (`path:line`). A `P` cell names what is
  missing, not what exists.
- **Competitor cells** come from the pages fetched in `competitor-gap-analysis.md`. `(mem)` marks
  a capability from general product knowledge that the fetched page did not state; treat those as
  unverified until checked against vendor docs.
- **ID** (`MX-nn`) is stable: competitor strategies and the round plan cite it.
- Rows are the capability surface, not a scoreboard. A row RRouter wins on is still listed when a
  competitor offers it differently.

Verified this pass (code reads, no tests run): request routes and middleware (`lib.rs:79-397`),
planner and policy (`planner.rs`, `policy.rs`, `capabilities.rs`), dispatcher and breaker
(`dispatch.rs`, `stream_dispatch.rs`, `breaker.rs`), proxy (`proxy.rs`), store schema and limits
(`store.rs`, `teams.rs`, `migrations.rs`), auth/registry (`routes/auth.rs`, `registry.rs`),
observability (`metrics.rs`, `telemetry.rs`, `events.rs`, `webhooks.rs`), model registry and
metadata (`models_registry.rs`, `model_shapes.rs`, `combo_meta.rs`), free mode and egress
(`free_mode.rs`, `egress.rs`, `quota_ping.rs`), dashboard (`ui/src/**`), deployment (`Dockerfile`,
`deploy/**`), config defaults (`config.rs`).

---

## 2. Corrections to the gap analysis (code over claims)

The gap analysis read RRouter status from `docs/ROADMAP.md`. Where the code disagrees, the code
wins. Each row below is a status change the plan must use.

| Gap row | Claimed | Code shows | Corrected |
| --- | --- | --- | --- |
| #8 per-request provider preferences | P | Full `provider` object and `x-rrouter-provider-*` headers are parsed and enforced as planner filters and ordering: `policy.rs:14-127` (`ProviderPolicy::from_body/from_headers/from_request`), `planner.rs:799` (sort by priority then `order_position`), `planner.rs:1285-1330` (`policy_reason`: ignore, only, data_collection, zdr, quantizations, require_parameters, max_price) | **S**, except `sort` (MX-22) |
| #9 request-level `models: [...]` | P | No request path reads `body["models"]`; the only `models` read is the free-mode routing knob (`planner.rs:143-155`). Combos are server-side objects (`store.rs:503`) | **M** (MX-20) |
| #11 error-class retry policy | P | One predicate decides everything: `Error::is_retryable_upstream` (`error.rs:129-141`) over a fixed status list; no per-provider or per-combo class, no "replay may double-bill" class | **P** (MX-27) |
| #12 active health feeding routing | P | Capacity headroom and quota utilisation do reorder the plan (`planner.rs:763-790`, `quota_utilization` at `:1335`), free mode ranks by probe class (`planner.rs:1080-1095`), egress health runs every 5 s (`lib.rs:79`). There is no periodic paid-path liveness probe and no rolling error-rate input | **P** (MX-33) |
| #13 session/conversation affinity | P | Affinity exists and is used: `affinity_of` hashes model, system, first message and `prompt_cache_key` (`proxy.rs:2568-2584`) and becomes the rotation offset (`planner.rs:593`) and combo round-robin index (`proxy.rs:372-380`). It is keyed on prompt content, not on a session header | **S** for prompt-prefix pinning, **M** for header-keyed (MX-19) |
| #17 budget-exhausted diversion | M | `try_free_fallback` diverts on `budget_exhausted`, `team_budget_exhausted`, `quota_exhausted` and `all_candidates_cooling_down` (`proxy.rs:1524-1620`), setting `x-rrouter-fallback: free` plus reason/model headers (`:1539-1545`). Only free-mode models are a diversion target | **P** (MX-45) |
| #18 native Ollama provider | P | The registry entry is `ProviderKind::Local` with `base_url: http://localhost:11434/v1/chat/completions`, `models_url: None` (`registry.rs:689-707`). OpenAI-compatible chat works; no discovery, no `/api/tags`, no keep-alive or `num_ctx` | **P** (MX-58, MX-59) |
| #21 coding-agent setup docs | M | The dashboard ships copy-paste recipes for omp, Claude Code, Codex, OpenCode, Cursor, Cline, the OpenAI and Anthropic SDKs and a generic client (`ui/src/pages/quickstart/recipes.ts:86-315`) | **S** (MX-52) |
| #22 retention/ZDR | M | A static per-provider capability table exists (`capabilities.rs:4-52`) and `provider.zdr` / `data_collection: deny` filter the plan (`planner.rs:1300-1317`), including `x-rrouter-zdr` (`policy.rs:203`). There is no per-key ZDR restriction and no stored provider retention metadata | **P** (MX-43) |
| #23 hierarchical budgets | P | Team budgets exist and are enforced: `Team { budget_tokens, budget_micros, budget_window }` (`teams.rs:46-53`) checked against `team_spend` (`state.rs:686-700`, code `team_budget_exhausted`). Missing: soft thresholds, and any level above team | **P** (MX-42, MX-44) |
| #24 budget/spend alerts | P | Webhook delivery is shipped, but the event vocabulary has no budget or provider-down event: `EventType` is key/team/connection CRUD plus `connection.degraded|recovered` and `audit.recorded` (`events.rs:23-74`) | **P** for transport, **M** for the events (MX-54) |
| #25 sessions / per-user attribution | M | `session_id` is captured from `x-opencode-session`, `x-session-id`, `x-claude-code-session-id`, `session-id` (`proxy.rs:2762-2778`), stored on the usage row (`store.rs:633`), exported in CSV (`routes/usage.rs:26,346`) and shown in request detail. No user or tag header, no filter, no grouping | **P** (MX-50) |
| #7 subscription-window awareness | S | Confirmed: `provider_usage.rs` refreshes plan windows, `quota_ping.rs` probes Claude/Codex quotas, `subscription_reserve_percent` skips near-exhausted accounts (`config.rs:128`, `planner.rs` headroom), and the dashboard renders reset countdowns (`ui/src/pages/providers/account-row.tsx:402-412`, `ui/src/pages/usage/quota-total.tsx:77-97`) | **S** (MX-35) |
| #31 multimodal parity | P | Images, speech, transcription, voices, embeddings, rerank and native search routes exist (`lib.rs:366-384`); model metadata already carries `video_input`/`video_output` flags (`model_shapes.rs:121-126`, `routes/models.rs:345-430`) but there is no video or realtime endpoint | **P** (MX-09, MX-10) |
| #33 batch execution | P | `/v1/batches` and `/v1/files` are relayed byte-identically only for providers that declare the URL (`routes/native.rs`, `Capability::Files|Batches`); no local execution | **P** (MX-11) |

Also worth recording as a compatibility defect rather than a gap: `provider.sort` is accepted
and **silently ignored** — `ProviderPolicy` has no `sort` member (`policy.rs:14-25`) and
`from_body` never rejects unknown keys, so an OpenRouter client asking for `sort: "throughput"`
gets default order with no error and no warning (test body at `policy.rs:388` includes it and
asserts nothing about it).

---

## 3. Capability matrix

### 3.1 Protocol surface

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-01 | OpenAI Chat Completions | S — `lib.rs:361`, `proxy.rs::proxy` | S | S | S | S | S | S | S | S |
| MX-02 | Anthropic Messages | S — `lib.rs:362`, `translate/anthropic.rs` | P (mem) | S | — | S | P (mem) | S (mem) | P | P (mem) |
| MX-03 | OpenAI Responses (+compact) | S — `lib.rs:363-364` | M (mem) | S (mem) | P (stateless) | M | M (mem) | P (mem) | M | M (mem) |
| MX-04 | Streaming SSE with cross-dialect translation | S — `translate/lib.rs:112-186`, commit gate `proxy.rs:4084-4142` | S | S | S | S | S | S | P | S |
| MX-05 | `count_tokens` | S — `lib.rs:365` | M | S (mem) | M | M | M | M | M | M |
| MX-06 | Embeddings | S — `lib.rs:366`, `proxy.rs:533` | S | S | S | M | S | S | P | S (mem) |
| MX-07 | Images / audio / voices | S — `lib.rs:381-384` | P (mem) | P | S (audio) | M | P | S (mem) | M | P |
| MX-08 | Rerank / native search | S — `lib.rs:367-368` | M / P | S / M | — | M | M | S (mem) | M | M |
| MX-09 | Video generation | M | P (mem) | P (mem) | — | M | M | M | M | M |
| MX-10 | Realtime (WebSocket) | M | M (mem) | P (mem) | — | M | M | M | M | P (mem) |
| MX-11 | Files and batches | P — forwarded only for OpenAI (`routes/native.rs`, `routes/files.rs`, `routes/batches.rs`) | P | P | M | M | M | P | M | M |
| MX-12 | Stateful Responses (`previous_response_id`) | M | P (mem) | P | M (docs) | M | M | M | M | M |
| MX-13 | Logprobs | M — no field in `core/types.rs` | S | S | M (docs) | M | S | S | P | P |
| MX-14 | Ollama API facade (`/api/chat`, `/api/tags`) | M — no route | M | M | S | M | M | M | M | M |

### 3.2 Routing

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-15 | Strategies: priority / weighted / least-latency / cheapest | S — `planner.rs:242-267`, `:638-678` | P (weights) | S (6+) | — | M | P (weighted) | P | M | P |
| MX-16 | Aliases, combos (fallback/round-robin/smart), disabled models | S — `planner.rs`, `routes/combos.rs`, `store.rs:503` | P (variants) | S (groups) | P (`cp`) | P (curation) | S (config objects) | S (virtual keys) | P | P (nodes) |
| MX-17 | Per-request provider preferences (`order/only/ignore/allow_fallbacks/data_collection/zdr/quantizations/max_price/require_parameters`) | S — `policy.rs:14-127`, `planner.rs:799,1285-1330` | S | P | — | M | P | M | M | M |
| MX-18 | `sort` by price/throughput/latency, percentile thresholds, `:nitro/:floor` shortcuts | M — `sort` parsed nowhere (`policy.rs:14-25`) | S | P | — | M | M | M | M | M |
| MX-19 | Session/conversation affinity | P — prompt-prefix hash only (`proxy.rs:2568-2584`); no session header | P | S (session affinity) | — | M | P | M | M | M |
| MX-20 | Request-level `models: [...]` fallback chain | M — only free-mode knobs (`planner.rs:143-155`) | S | P | — | M | P | M | P | P |
| MX-21 | Context-window pre-check and fallback to a larger window | M — context is metadata only (`routes/models.rs:345-430`, `combo_meta.rs:431-475`), never a planner filter | P (mem) | S | M | M | M | M | M | M |
| MX-22 | Canary / percentage split | P — one rule per process (`config.rs:127`, `planner.rs:272-290`) | P | P | — | M | P | P | M | S (visual flow) |
| MX-23 | Dynamic routing rules: metadata match, multi-arm percent, rate/budget node with fallback path, versioning | M | P | P | — | M | P (conditional) | P | M | S |
| MX-24 | Tiered combos (subscription → cheap → free) | P — combos + free mode + reserve; no tier labels | P | P | — | P (curation) | P | P | M | P |

### 3.3 Reliability, retries, health

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-25 | Retries with jitter, `Retry-After`, attempt budget, deadline | S — `dispatch.rs:20-74,586-620`, `config.rs:17-32` | S | S | — | P | S | S | P | S |
| MX-26 | Failover between candidates before any client byte | S — commit gate `proxy.rs:4084-4142`, `stream_dispatch.rs:29` | S | S | — | P | S | S | S | S |
| MX-27 | Error-class retry/failover policy per provider/combo | P — single predicate `error.rs:129-141` | P (mem) | S (`RetryPolicy`) | — | M | S (status triggers) | P | M | P |
| MX-28 | Circuit breaker with half-open probe, epoch-matched verdicts | S — `breaker.rs:54-205`, `record_success_ticket:188` | S | S | — | M | M (mem) | S | P | P |
| MX-29 | Cooldown on 429/401/404/408 and failure-rate thresholds | P — 429 strike and status list only (`breaker.rs:234,288-300`); no rolling rate | S | S (`allowed_fails`, `cooldown_time`) | — | M | P | S | M | P |
| MX-30 | Timeouts: connect, first byte, idle, whole request | S — `config.rs:17-20`, `proxy.rs:2825-2826,4093` | P (mem) | S | — | M | S | P | M | P |
| MX-31 | Hedging | P — non-streaming only (`config.rs:126`, `dispatch.rs:110`) | P (mem) | P | — | M | M | P | M | M |
| MX-32 | Admission control / concurrency shed with 503 + `Retry-After` | P — semaphore exists but default is unlimited (`state.rs:116`, `config.rs:980-984`); 503 path `lib.rs::overloaded_response` | P (mem) | P | — | M | P | P | M | S (edge) |
| MX-33 | Active health probes feeding routing | P — free-mode probe rank (`planner.rs:1080-1095`), capacity headroom (`:763-790`), egress health; no periodic paid-path liveness or error rate | S (uptime) | S (background health) | — | M | P | S (adaptive) | P | P |
| MX-34 | Capability probing (context ladder, recall, max output, vision, tools, reasoning) | S — `probe.rs:12-60`, `routes/probes.rs` | P (mem) | P | — | M | M | M | M | M |
| MX-35 | Subscription-window awareness, reserve, reset countdown | S — `provider_usage.rs`, `quota_ping.rs`, `config.rs:128`, `ui/.../account-row.tsx:402-412` | — | P | — | P | — | — | — | — |
| MX-36 | Graceful shutdown that drains accounting | P — `Store::drain` exists (`store.rs:900`) but F11 is open (no drain at shutdown) | — | P | — | — | P | P | P | — |
| MX-37 | Panic isolation per request | M — no `CatchPanicLayer` in `crates/` | — | P | — | — | P | P | — | — |

### 3.4 Caching

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-38 | Exact-match response cache with TTL and bypass | S — `proxy.rs:1910-1950`, `config.rs:120-122`, `x-rrouter-cache: bypass` (`proxy.rs:3043`) | P (mem) | S | — | M | P | S | S (caching) | S |
| MX-39 | Semantic cache with operator embedding model | S — `semantic.rs`, `config.rs:129-133` (opt-in, non-streaming) | M | P (mem) | — | M | M | S (semantic) | M | S (mem) |
| MX-40 | Prompt-cache breakpoints inserted automatically across providers | M — client `cache_control` passes through; nothing is inserted | P (mem) | P | — | P (curation) | M | M | M | P (mem) |
| MX-41 | Cache read/write token accounting | S — `store.rs:621-622` | P | S | P | P | P | P | S | P |

### 3.5 Budgets, limits, governance

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-42 | Per-key RPM/TPM, token and USD budgets, daily/weekly/monthly/lifetime windows, expiry, spend | S — `store.rs:123-143`, `state.rs:550-760`, `x-rrouter-budget-remaining-*` (`proxy.rs:4397-4400`) | P (credits) | S | — | P (workspace budgets) | P | S (hierarchical) | P | S (budget node) |
| MX-43 | Retention/ZDR policy and per-request data-policy filter | P — capability table + per-request filter (`capabilities.rs`, `planner.rs:1300-1317`); no per-key restriction, no stored provider retention | P (zdr flag) | P | — | S (published policy) | M | M | M | M |
| MX-44 | Team budgets and team-scoped spend | S — `teams.rs:46-53`, `state.rs:686-700` | P (workspaces) | S (teams) | — | P (workspace budgets) | P | S (customer) | P | P |
| MX-45 | Budget-exhaustion diversion instead of 429 | P — free-mode diversion (`proxy.rs:1524-1620`); no cheaper paid model, no operator target | P (mem) | P | — | P (tiering) | P | P | P | S (budget node) |
| MX-46 | Model allowlists per key (exact + `provider/*` globs) | S — `policy.rs:242-256`, `planner.rs:516-531`, `routes/keys.rs` | P (mem) | S | — | S (enabled models) | P | S | P | M |
| MX-47 | Soft thresholds, spend alerts, anomaly notices | M — no event type (`events.rs:23-74`) | P (mem) | P | — | P (mem) | P | P | S (alerts) | P |

### 3.6 Identity, tenancy, auth

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-48 | Local auth: first-run setup, argon2id, JWT sessions, recovery codes, invites, roles, CSRF, audit | S — `routes/auth.rs` (16 handlers), `store/users.rs`, `ROADMAP` identity section | S (OAuth login) | S (enterprise SSO) | — | S (workspaces) | S | S | P | S (Zero Trust) |
| MX-49 | SSO (OIDC/SAML), SCIM, org directory | M — no OIDC/SAML for dashboard login; `openid` appears only in upstream provider OAuth scopes (`auth/flows.rs`) | S (mem) | S | — | P (mem) | S | S (enterprise) | P | S |
| MX-50 | Session/user/tag attribution and grouping | P — `session_id` from four headers, stored and CSV-exported (`proxy.rs:2762-2778`, `store.rs:633`); no user/tag header, no filter/group | P (mem) | S (tags) | — | P | S (custom props) | P | S (sessions) | P (custom reporting) |
| MX-51 | Tenant isolation (team-owned accounts and keys) | S — planner `team_id` scope, `ROADMAP` contract note, `store.rs::list_connections_scoped` | P (workspaces) | S | — | S (workspaces) | P | S | P | P |
| MX-52 | API key scopes (inference/admin) + admin token | S — `store.rs:68-72`, `config.admin_token`, `routes` middleware `require_admin/require_reader` | S | S | — | S | S | S | S | S |
| MX-53 | Coding-agent / SDK setup snippets in the dashboard | S — `ui/src/pages/quickstart/recipes.ts:86-315` (9 recipes) | P (mem) | P | P | S (Zen docs) | P | P | P | S (mem) |

### 3.7 Observability

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-54 | Prometheus metrics (requests, duration histogram, attempts, breaker, cache, guardrail, PII, RTK) | S — `metrics.rs:246-420` | P (mem) | S | — | P | P | S | P | S (analytics) |
| MX-55 | OTLP span export + W3C trace context continuation | S — `telemetry.rs:323-339` (`otel` feature), traceparent continuation, request/attempt rows | M (mem) | S | — | M | P | P | P | P (mem) |
| MX-56 | Per-request and per-attempt records, CSV/series export, retention sweep | S — `store.rs:608-681`, `routes/usage.rs` | S (mem) | S | — | P | P | S | S | S |
| MX-57 | Webhooks with HMAC signing, outbox, retries, dead-lettering | S — `events.rs`, `webhooks.rs`, `routes/webhooks.rs` | M (mem) | P | — | M | P | P | S | P |
| MX-58 | Operator events for provider-down / breaker-trip / budget threshold | M — event vocabulary has none (`events.rs:23-74`) | P (mem) | P | — | M | P | P | S | P |
| MX-59 | Request capture with redaction controls and replay | P — capture exists (`routes/usage.rs:471`, `settings::capture_bodies`); no replay | P (mem) | P | — | M | P | P | S | P |
| MX-60 | Access logs (text/JSON) and in-memory system log page | S — `syslog.rs`, `routes/system_logs.rs`, `config.log_format` | P | S | P | M | P | P | S | S |

### 3.8 Guardrails

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-61 | Built-in guardrails: prompt cap, blocked phrases, output scan, PII redaction (stream-aware) | S — `store.rs:153-210`, `redaction.rs:100-141`, `proxy.rs:1707,1788` | P (mem) | P | — | P | S (40+) | P | P | P (DLP, mem) |
| MX-62 | Pluggable external guardrail / moderation callout | M — no HTTP hook; no `/v1/moderations` route | P (mem) | P (mem) | — | P (mem) | S (BYO) | S (plugins) | P | P |

### 3.9 Model discovery, metadata, pricing

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-63 | Catalog sync from upstreams, `/v1/models` with context, max output, modalities, capabilities, effort, reasoning | S — `models_registry.rs`, `routes/models.rs:318-440`, `model_shapes.rs` | S | S | P (`/api/tags`) | S (curated) | P | P | M | P |
| MX-64 | Presets, groups, aliases, disabled models, custom models | S — `routes/model_presets.rs`, `routes/models.rs`, `routes/aliases` | P (mem) | P | P (`cp`) | P | P | P | M | P |
| MX-65 | Free-model discovery and free fallback | S — `free_mode.rs`, `docs/FREE_MODE.md` (OpenCode Zen/OpenRouter catalogs) | P (`:free`) | P | — | S (free models) | M | M | M | M |
| MX-66 | Native Ollama discovery, pull status, `num_ctx`, keep-alive | M — `models_url: None` (`registry.rs:689-707`) | M | P | S | M | M | M | M | M |
| MX-67 | Per-request USD cost accounting and spend views | S — `models_registry.rs:530` (`cost_micros`), `routes/usage.rs`, `store.rs::api_key_cost_spend` | S | S | — | P | P | S | S | S |
| MX-68 | Pricing exposed on the model listing (OpenRouter-style `pricing`) | P — cost is stored and returned by `/api/models` (`ModelItem.cost`, `models_registry.rs:162`) but `model_json` for `/v1/models` omits it (`routes/models.rs:318-440`) | S | S | M | P | M | M | M | M |
| MX-69 | Markup, invoicing, billing export | M | P (fees) | P (mem) | — | P (pay-as-you-go) | P | P | P | P |

### 3.10 Providers, subscriptions, local runtimes

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-70 | OAuth subscription accounts (Claude Code, Codex, GitHub, Google Antigravity) | S — `registry.rs:247-350` (`ProviderKind::OAuth`) | M | P (mem) | — | M | M | M | M | M |
| MX-71 | Subscription OAuth breadth (Gemini CLI, Grok, Kimi, Kiro, Cursor, Qwen) | S — 6 OAuth providers: Claude Code, Codex, GitHub, Google Antigravity, Gemini CLI (`gemini-cli`, Google installed-app PKCE + Code Assist project discovery) and Qwen Code (`qwen-code`, PKCE device code) — `registry.rs`, `gemini.rs`, `qwen.rs`; Grok/Kimi/Kiro/Cursor not supported: terms (`docs/decisions/0096-oauth-breadth.md`); `gemini` stays API-key only | M | P | — | M | M | M | M | M |
| MX-72 | API-key provider breadth | S — 13 built-in + 4 community JSON (`providers/community/{azure,cohere,fireworks,jina}.json`) | S | S (100+) | — | P (curated) | S (40+) | S (23+) | P | S |
| MX-73 | Custom/self-hosted endpoints and egress relay pool | S — custom profiles (`provider_catalog.rs`), `egress.rs:21-29` (Worker/Vercel/Netlify/Deno/VPS/Custom) | P | P | S (local) | P | P | P | M | P |

### 3.11 DX, deployment, admin

| ID | Capability | RRouter | OpenRouter | LiteLLM | Ollama | Zen | Portkey | Bifrost | Helicone | CF AI GW |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MX-74 | Published SDKs / client libraries | M — OpenAI/Anthropic-compatible only | P (mem) | P | S (lib) | M | P | P | P | P |
| MX-75 | Deployment artifacts: distroless multi-arch image, compose, k8s, Helm, systemd, Caddy, Grafana | S — `Dockerfile`, `docker-compose.yml`, `deploy/{k8s.yaml,helm,rrouter.service,Caddyfile.example,grafana-dashboard.json}` | S (hosted) | S | S | S (hosted) | S | S | S | S (edge) |
| MX-76 | Self-update, backup, config inspection CLI | S — `updates.rs`, `main.rs:29-165` (`backup`, `--check-config`, `--print-config`, `--healthcheck`, `--ready`) | — | P | P | — | P | P | P | — |
| MX-77 | Admin dashboard (providers, keys, models, routing, usage, audit, teams, users, webhooks, settings) | S — `ui/src/pages` (19 top-level pages + 12 sections), `ui.rs:17-26` | S | S | P | S | S | S | S | S |
| MX-78 | Playground, versioned prompt templates, evals | S — `routes/{templates,evals}.rs`, `ui/src/pages/{playground,templates,evals}` | P (mem) | P | — | M | S (prompt mgmt) | P | S | P |
| MX-79 | Inbound tool-result compression (RTK) and terse-output instruction (caveman) | S — `rrouter-rtk`, `rrouter-caveman`, `routes/compression.rs`, toggles + per-request bypass | M | M | M | M | M | M | M | M |
| MX-80 | MCP gateway / tool aggregation | M — no MCP code in `crates/` | M | S | — | M | P | S | M | M |
| MX-81 | Multi-node / clustering / shared rate limits | M — one process, SQLite WAL; `ROADMAP` decision | S (hosted) | S (Redis) | — | S (hosted) | S | S (enterprise) | S | S |

---

## 4. Per-competitor: upsides, what RRouter lacks, strategy

Each section names the milestone (PLAN rounds: **R1** core robustness in flight, **R2** routing
parity, **R3** ecosystem, **D** deferred) and the matrix IDs it closes.

### 4.1 OpenRouter

**Upsides.** Per-request provider routing (`order/only/ignore/sort/max_price/quantizations`,
percentile thresholds, `:nitro`/`:floor`/`:exacto`), default-on fallbacks, a hosted catalog with
published pricing, and tool-call-quality ranking ("Auto Exacto"). Its client-visible contract is
the de-facto drop-in format for Cline, Roo and OpenCode.

**What RRouter lacks.** `sort` (silently ignored today, MX-18), percentile thresholds and the
`:nitro`-style shortcuts (MX-18), tool-call-quality ranking (no equivalent row — tracked as
MX-27 input), request-level `models` array (MX-20), and pricing on `/v1/models` (MX-68).
Everything else in OpenRouter's provider-routing object already ships (MX-17, corrected in §2).

**Strategy.**
- **R2 (blocker):** implement `sort` (`price|throughput|latency`) and reject unknown `provider`
  keys with a 400 instead of ignoring them — the silent ignore is the migration bug (MX-18).
  Extend `policy_reason`/ordering, no new module.
- **R2:** request-level `models: [...]` chain resolved as an implicit combo per request, before
  key/alias expansion (MX-20).
- **R2:** publish `pricing` and `context_length` on `/v1/models` from the existing `ModelItem.cost`
  (MX-68); zero new storage.
- **R3:** tool-call-quality penalty derived from attempt/usage rows (parse-failure rate) as an
  extra ordering key (feeds MX-27), and `preferred_min_throughput`/`preferred_max_latency` only
  once latency history exists per candidate.

### 4.2 LiteLLM

**Upsides.** The deepest routing surface: seven strategies incl. least-busy/usage-based, routing
groups, session affinity, context-window and content-policy fallbacks, per-error-type
`RetryPolicy`, background health checks with per-deployment cooldown (`allowed_fails`,
`cooldown_time`), and per-key/team model limits. It is the reference for "policy as config".

**What RRouter lacks.** Error-class policy (MX-27), rolling failure-rate cooldown (MX-29),
context-window pre-check (MX-21), least-busy/usage-based strategies (MX-15), header-keyed session
affinity (MX-19), and SSO/SCIM for the control plane (MX-49). The team budget and per-key limits
it is often chosen for already exist (MX-42, MX-44, MX-46).

**Strategy.**
- **R1 (already scoped):** F14 lands the retry-class split; finish it as a per-provider/combo
  table in `config.rs` (`retry.terminal[]`, `retry.same[]`, `retry.failover[]`) and route
  `is_retryable_upstream` through it (MX-27). This is the single highest-leverage parity item.
- **R2:** rolling error rate per candidate from attempt rows, fed into `headroom_order` next to
  capacity hints; add `allowed_fails`/`cooldown` to the breaker policy (MX-29).
- **R2:** context fit: skip candidates whose `ModelInfo.max_tokens`/context is below the estimated
  prompt (the registry already parses context, `catalog.rs:87-100`), and fail over on
  `context_length_exceeded` (MX-21).
- **R2:** least-busy and usage-based strategies on the existing `Strategy` enum (MX-15); accept
  `x-rrouter-session` as the affinity key alongside the prompt hash (MX-19).
- **R3:** SSO/SCIM is a product decision, not a parity blocker; defer unless the user asks (MX-49).

### 4.3 Ollama

**Upsides.** Zero-config local serving, a native API every tool speaks (`/api/chat`, `/api/tags`,
`/api/pull`), Modelfile `num_ctx`, aliasing via `ollama cp`, and an OpenAI-compatible facade that
covers chat, responses, embeddings and audio.

**What RRouter lacks.** A first-class Ollama provider: discovery (`models_url: None`), native
facade routes (MX-14), `num_ctx`/keep-alive (MX-66), and Ollama's own tag listing in the model
picker. The reverse (RRouter in front of Ollama) already works via the OpenAI-compatible base URL
(`registry.rs:689-707`).

**Strategy.**
- **R3:** add `models_url: http://localhost:11434/api/tags` + a tag→model normalizer so local
  models appear in the registry without a manual connection (MX-66).
- **R3:** mount `/api/chat` and `/api/tags` as a thin translation layer over the existing
  `OpenAiChat` path (MX-14); reuse `translate` — do not write a second request pipeline.
- **R3:** `num_ctx`/`keep_alive` as provider `extra` passthrough fields; `ollama cp` is a local
  alias, already covered by RRouter aliases (MX-16).

### 4.4 OpenCode + Zen

**Upsides.** Curation: only agent-tested models, per-model native endpoints, workspaces with
per-member budgets and enabled-model lists, BYO providers, published retention policy per model,
prepaid credits and auto-reload.

**What RRouter lacks.** Curation signals (a tested-for-agents flag), per-workspace enabled-model
lists (team-scoped allowlists exist only per key, MX-46), published per-model retention
(MX-43), and prepaid credits (deliberately removed — ADR 0001). RRouter's free-mode catalog
already ingests OpenCode Zen's model list (`docs/FREE_MODE.md:38`, `free_mode.rs`).

**Strategy.**
- **R3:** a `tier`/`tested` flag on model rows surfaced in presets and honoured by `cheapest`
  and fallback (MX-24); curation becomes data, not a hosted service.
- **R2:** team-scoped model allowlist (team → key inheritance) closes the workspace gap with the
  existing `allowed_models` machinery (MX-46).
- **R3:** publish a per-provider retention table in `/api/capabilities` (the static table already
  exists) so operators can answer "what leaves the building" (MX-43).
- **D:** prepaid credits stay removed; budgets are the cost control (ADR 0001).

### 4.5 Portkey

**Upsides.** Declarative config objects (fallbacks with status-code triggers, weighted load
balance, conditional routing, up to 5 retries, timeouts), 40+ guardrails plus BYO, tiny footprint,
and a broad framework integration surface.

**What RRouter lacks.** Status-code-triggered fallback config (MX-27), conditional routing
(MX-23), and the external guardrail callout (MX-62). Built-in guardrails are narrower than
Portkey's 40+ but cover the four operators actually configure (MX-61).

**Strategy.**
- **R2:** the retry-class table from 4.2 doubles as Portkey's "which statuses trigger a fallback"
  (MX-27).
- **R2:** conditional routing rules table (match on key/team/header/metadata → combo), versioned
  and reloadable, replacing the one-rule canary (MX-23). This is the L-sized item; split it after
  R2.1-R2.4 land.
- **R3:** pre/post HTTP callout hook in the guardrail path with a hard timeout and fail-open/closed
  switch (MX-62). Do not build a 40-check library.

### 4.6 Bifrost

**Upsides.** Go gateway with vendor-claimed ~11 µs overhead at 5k RPS, weighted multi-key
balancing, 23+ providers, virtual keys with hierarchical budgets (key/team/customer), semantic
cache, plugin middleware, MCP gateway, enterprise adaptive load balancing and clustering.

**What RRouter lacks.** A customer level above teams (MX-44), plugin middleware (no equivalent
row; closest is MX-62), MCP gateway (MX-80), and clustering (MX-81). RRouter already has virtual
keys, hierarchical key→team budgets, semantic cache and adaptive ordering by capacity.

**Strategy.**
- **R2:** add a `customer` scope above team with an aggregate USD cap; schema is additive
  (`migrations.rs`, `SCHEMA_VERSION = 52`) and the enforcement point is `state.rs::admit` (MX-44).
- **R3:** plugin/middleware is out of scope; the guardrail callout (MX-62) covers the real use.
- **D:** MCP gateway and clustering are deferred by PLAN; revisit only after R3 ships.

### 4.7 Helicone

**Upsides.** Observability-first: sessions, per-user metrics, custom properties, caching, custom
rate limits, prompt management, fallback routing. Open source.

**What RRouter lacks.** Session and per-user grouping in the dashboard and CSV (MX-50), custom
properties/tags on usage rows (MX-50), replay (MX-59), and alerting (MX-47, MX-58). Metrics,
usage rows, attempt rows and webhooks already exceed Helicone on the transport side.

**Strategy.**
- **R2:** accept `x-rrouter-session`, `x-rrouter-user`, `x-rrouter-tag`; persist on the usage row
  (`store.rs:608-638`), add filters and `group_by` arms in `routes/usage.rs` (MX-50). Small,
  additive, unlocks the Activity views.
- **R2:** emit `budget.threshold` and `provider.down` through the existing outbox (MX-47, MX-58).
- **R3:** replay-against-another-model from the captured body, with the existing redaction controls
  (MX-59).

### 4.8 Cloudflare AI Gateway

**Upsides.** Zero-infra edge proxy with caching, rate limiting, retries, model fallback, analytics,
and dynamic routing as a versioned visual flow (conditional, percentage, rate-limit node,
budget-limit node) with instant rollback.

**What RRouter lacks.** The rules engine with versions and rollback (MX-23), budget-node diversion
to a configured target (MX-45), and edge deployment (not a goal). RRouter matches the caching,
rate limiting, retries, fallback and analytics rows locally.

**Strategy.**
- **R2:** versioned routing-rules table with `version`, `active`, `rollback_to`; the canary becomes
  one rule in it (MX-23, MX-22).
- **R2:** diversion target per key/team: on budget/RPM exhaustion plan against a configured
  cheaper model or local Ollama connection instead of returning 429; the free-mode diversion is
  the prototype (MX-45).
- **D:** edge/multi-region is out of scope for a single binary; document the Caddy/Cloudflare
  fronting pattern already in `deploy/` (MX-75).

---

## 5. Milestone mapping

| Milestone | Items | Matrix IDs |
| --- | --- | --- |
| **R1** core engine robustness (in flight) | truncation/commit/breaker/timeouts, error-class retry foundation, accounting on disconnect, store off the async workers | MX-04, MX-25, MX-26, MX-27 (foundation), MX-28, MX-30, MX-36 |
| **R2.1** error-class retry/failover policy | per-provider/combo classes, status-trigger table, `Retry-After` above max opens the breaker | MX-27 |
| **R2.2** health and cooldown | rolling error rate per candidate, `allowed_fails`/`cooldown_time`, periodic liveness probe on the paid path | MX-29, MX-33 |
| **R2.3** provider prefs completion | `sort`, strict unknown-key rejection, request-level `models` chain, pricing on `/v1/models` | MX-18, MX-20, MX-68 |
| **R2.4** context fit | prompt estimate, candidate filter, context-length fallback | MX-21 |
| **R2.5** attribution and alerts | `x-rrouter-session|user|tag`, filters and grouping, `budget.threshold`/`provider.down` events | MX-50, MX-47, MX-58 |
| **R2.6** affinity and strategies | header-keyed affinity, least-busy/usage-based | MX-19, MX-15 |
| **R2.7** diversion and rules | budget diversion target, versioned conditional rules | MX-45, MX-23, MX-22 |
| **R3.1** Ollama native | discovery, `/api/chat` + `/api/tags` facade, `num_ctx`/keep-alive | MX-14, MX-66 |
| **R3.2** OAuth breadth | Gemini CLI / Grok / Kimi / Kiro where terms allow | MX-71 |
| **R3.3** prompt-cache breakpoints | auto `cache_control` for Anthropic dialect, `prompt_cache_key` for OpenAI | MX-40 |
| **R3.4** agent snippets and curation | extend quickstart recipes, `tested`/tier flag, team-scoped allowlists | MX-53, MX-24, MX-46 |
| **R3.5** guardrail callout and replay | external pre/post hook, replay against another model | MX-62, MX-59 |
| **D** deferred | MCP gateway, clustering, realtime/video, stateful Responses, prepaid credits | MX-10, MX-12, MX-80, MX-81 |

## 6. Open decisions this matrix forces

1. `provider.sort` must stop being silently ignored. Recommend: 400 on unknown `provider` keys
   (OpenRouter clients then fail loudly instead of routing wrong). Needs a compat note in
   `docs/CONFIG.md` and a changelog entry.
2. Session attribution: recommend reusing the four accepted headers plus `x-rrouter-user`/`-tag`,
   with the row columns already present (`session_id`) and two new nullable text columns; additive
   migration, no backfill.
3. Customer-level budgets: recommend deferring until a real operator asks, since team budgets plus
   key budgets cover the self-hosted case (Bifrost/Vercel parity is the only driver).
4. Retention/ZDR: recommend storing the static table as data (provider → {retention, zdr,
   training}) and adding a per-key `zdr_only` flag, rather than extending the hardcoded
   `capabilities()` match.

## 7. Caveats

- Competitor cells marked `(mem)` are not verified against vendor pages this pass; `Kong`,
  `Vercel AI Gateway` and `CLIProxyAPI/9router` were in scope for the gap analysis but are not
  matrix columns (their distinguishing features are covered by MX-23, MX-45, MX-70, MX-71).
- Ollama, Kong, Helicone and Cloudflare pages were thin in the source fetch, so some of their
  cells are `P`/`M` by absence of documentation, not by proven absence of the feature.
- The RRouter column is code truth at `0.41.0`; F5/F8/F11/F13/F14 are still open in this tree and
  are reflected as `P` even where `docs/ROADMAP.md` claims the area is shipped.
- Round 1 slices land in parallel with this document; re-read `ARCHITECTURE.md` §1.8 before
  scoping R2 so a landed fix is not re-planned.
