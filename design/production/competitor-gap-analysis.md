# Competitor gap analysis (as of 2026-12-10)

Baseline: `docs/ROADMAP.md` (0.41.0). Evidence is from the official pages in the Source column, fetched this session.
Items marked (mem) come from general product knowledge, not a page fetched this session; verify before building.
Ollama, Kong, Helicone and Cloudflare pages were thin, so some rows are limited to what the page stated.

## 1. Per-competitor strengths

| Product | Strengths users choose it for | Robustness notes | Source |
| --- | --- | --- | --- |
| OpenRouter | Hosted catalog of many models behind one key. Per-request provider routing: `order`, `only`, `ignore`, `sort` (price/throughput/latency), `max_price`, `quantizations`. Soft `preferred_min_throughput` / `preferred_max_latency` percentile thresholds. `:nitro` / `:floor` / `:exacto` shortcuts. `zdr`, `data_collection: deny`, `require_parameters` policy filters. Tool-call-quality ranking (Auto Exacto). | Fallbacks on by default. Default routing weights price, throughput, TTFT, 429s, error rates and tool-call quality. Failing providers get no traffic until they recover. | https://openrouter.ai/docs/features/provider-routing ; https://openrouter.ai/docs/features/exacto-variant |
| OpenCode + Zen | Terminal coding agent. Zen is a curated, team-tested model gateway, pay-as-you-go from prepaid credits. Native endpoint per model (OpenAI/Anthropic/Google). Workspaces with per-member budgets, per-workspace enabled-model lists, BYO providers. Published retention policy per model. Auto-reload. | Value is curation: only models tested for agent use are offered. | https://opencode.ai/docs/zen/ |
| Ollama | Local-model runtime. OpenAI-compatible `/v1/chat/completions`, `/v1/responses` (stateless), `/v1/embeddings`, audio. Tools, vision (base64), structured output, `reasoning_effort`. `ollama cp` aliasing to fake OpenAI names. Modelfile `num_ctx`. | No multi-provider failover. Strength is zero-config local serving. Gaps it documents: no logprobs, no stateful Responses. | https://docs.ollama.com/api/openai-compatibility |
| LiteLLM proxy | Strategies: simple-shuffle, latency, least-busy, cost, usage-based, custom, routing groups, session affinity. Context-window and content-policy fallbacks. Pre-call checks (context size, region). Background health checks that route around unhealthy deployments. Per-key and team model limits. | Per-deployment cooldown on 429, >50% failures per minute, or 401/404/408. `allowed_fails`, `cooldown_time`. `RetryPolicy` per error type. Exponential backoff on 429 only. | https://docs.litellm.ai/docs/routing ; https://docs.litellm.ai/docs/proxy/health |
| Portkey Gateway | Declarative config objects: fallbacks (choose which status codes trigger), weighted load balance, conditional routing, up to 5 retries, request timeouts. 40+ guardrails plus BYO. Many frameworks supported. Tiny footprint (vendor claim, 122kb). | Retries with exponential backoff. Circuit breaker not documented on the fetched page. | https://github.com/Portkey-AI/gateway |
| Helicone | Observability-first: sessions, per-user metrics, custom properties, caching, custom rate limits, prompt management, fallback provider routing. Open source. | Fallbacks via provider routing. Page is thin. | https://docs.helicone.ai/gateway/overview |
| Kong AI Gateway | Plugin model on an API gateway: load balancing/failover, semantic cache, prompt guard, PII sanitizer, token/cost-based rate limiting, MCP server plugin, AWS guardrails. Fits orgs already on Kong. | Algorithm names not on the fetched page (consistent-hash, lowest-latency, semantic exist per (mem)). | https://developer.konghq.com/ai-gateway/ |
| Bifrost (maximhq) | Go gateway, vendor-claimed ~11 us overhead at 5k RPS. Weighted multi-key balancing. 23+ providers. Virtual keys with hierarchical budgets (key/team/customer). Semantic cache. Plugin middleware. MCP gateway. Enterprise: adaptive load balancing, clustering, guardrails. | Automatic failover and key/provider load balancing. Overhead numbers are vendor benchmarks only. | https://github.com/maximhq/bifrost |
| CLIProxyAPI / 9router / OmniRoute-style | Turn OAuth subscriptions (Claude Code, Codex, Gemini CLI, Grok, Kimi, Antigravity) into OpenAI/Claude/Gemini-compatible APIs. Multi-account round-robin. Management API, Go SDK (CLIProxyAPI). 9router: tiered combos (subscription -> cheap -> free), per-provider quota windows with reset countdowns (5h/daily/weekly), many format translations (Cursor, Kiro, Vertex, Ollama), cloud sync of settings. | Quota-window awareness drives failover so coding continues when a subscription runs dry. | https://github.com/router-for-me/CLIProxyAPI ; https://github.com/decolua/9router |
| Cloudflare AI Gateway | Zero-infra edge proxy: caching, rate limiting, retries, model fallback, analytics, logging. Dynamic routing as a visual flow: conditional (metadata), percentage split, rate-limit node, budget-limit node, model node, with versioning and instant rollback. Other features such as BYOK, unified billing, DLP are (mem), not on fetched page. | Rate/budget nodes divert to a fallback path instead of failing. | https://developers.cloudflare.com/ai-gateway/ ; https://developers.cloudflare.com/ai-gateway/features/dynamic-routing/ |
| Vercel AI Gateway | One key for all modalities (text, image, video, speech, realtime, embeddings, rerank). Chat, Responses and Anthropic Messages endpoints. Documented setup for Claude Code, Codex, Cursor, OpenCode. Zero markup, BYOK. Budgets per team/project/key/member (402 on exceed). Per-request log of every routing attempt. Provider order/filter, model fallbacks, `caching: 'auto'` cross-provider prompt caching, OIDC auth, custom reporting by user/tag. | Ordered provider failover plus model fallbacks. Response metadata states which provider served. | https://vercel.com/docs/ai-gateway |

## 2. Gap table

Status: S = shipped, P = partial, M = missing. Size: S/M/L. Area: CORE, ROUTE, DX, OBS, GOV, ECO.

| # | Strength (source) | Status | What to build | Why users care | Size | Area |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Provider fallbacks, retries, breaker (all) | S | none | | | |
| 2 | Priority/weighted/latency/cheapest strategies (OR, LiteLLM, Bifrost) | S | none | | | |
| 3 | Per-key RPM/TPM/budget/model allowlist (LiteLLM, Bifrost, Vercel) | S | none | | | |
| 4 | Exact + semantic cache (Kong, Bifrost, CF) | S | none | | | |
| 5 | Guardrails + PII (Portkey, Kong) | P | Keep built-ins. Add pluggable external guardrail hook (HTTP callout pre/post) | Portkey has 40+ checks, Kong delegates to AWS | M | GOV |
| 6 | Webhooks, OTLP, Prometheus (Helicone, LiteLLM) | S | none | | | |
| 7 | Subscription-window awareness (9router, CLIProxyAPI) | S | Reserve + usage exists. Could add per-account window reset countdown in UI if absent | | S | ROUTE |
| 8 | Per-request routing preferences: `provider` object with order/only/ignore/sort/max_price/zdr/require_parameters (OR, Vercel) | P | Accept a `provider` / `x-rrouter-*` per-request override that narrows and re-sorts the plan. `/api/route/explain` already computes plans, so reuse it | Clients (Cline, Roo, OpenCode) send OpenRouter-style prefs; drop-in OpenRouter replacement | M | ROUTE |
| 9 | Model-level fallback list in request (`models: [...]`) (OR, Vercel, LiteLLM) | P | Combos cover it server-side. Add request-level `models` array and per-key default fallback chain | Replaces OpenRouter `models` usage without defining a combo first | S | DX |
| 10 | Context-window fallback + pre-call context check (LiteLLM) | M | Skip candidates whose context window < estimated prompt; fall back to larger model on context-length error | Long agent sessions hit this constantly; avoids a wasted 400 | M | CORE |
| 11 | Error-class-aware retry/fallback policy (Portkey status-code triggers, LiteLLM RetryPolicy) | P | Per-provider/combo config: which statuses retry, which fall over, which are terminal (content-policy, 400 context) | Stops retrying non-retryable errors; fixes surprise failover on content policy | M | CORE |
| 12 | Background active health probes feeding routing (LiteLLM, OR uptime) | P | Probes exist (connectivity). Feed periodic probe + rolling error rate into plan ordering and auto-cooldown (429/401/404/408, >50% fail rate) | Routes around a dead provider before a user request pays for it | M | CORE |
| 13 | Session / conversation affinity (LiteLLM; RRouter does round-robin member pinning for combos) | P | Generalize pinning to all strategies keyed on a session header / prompt-cache prefix | Keeps provider prompt caches warm (cost) | S | ROUTE |
| 14 | Tool-call-quality ranking (OR Exacto) | M | Track per-provider/model tool-call parse-failure and malformed-JSON rate from usage rows; expose as a sort/penalty | Cheap providers often break tool calls; agents fail silently | M | ROUTE |
| 15 | Streaming mid-stream resilience | P | Retry only before first byte today. Add optional mid-stream continue is hard; instead emit a well-formed terminal error frame per dialect and record partial usage | Truncated streams corrupt agent state; clean errors let clients retry | M | CORE |
| 16 | Dynamic routing flows: conditional on metadata, percentage, rate/budget node with fallback path (CF, Portkey conditional) | P | Canary is one rule per process. Add rules table: match on key/team/header/metadata -> combo/model, multiple percent arms, with version + rollback | Tenant/plan-based routing without redeploy | L | ROUTE |
| 17 | Budget-exceeded diversion rather than reject (CF budget node) | M | Per-key option: on budget/RPM exhaustion, reroute to a cheaper model or local Ollama instead of 429 | Graceful degradation for agents | S | GOV |
| 18 | Ollama as a first-class provider: auto-discover local models, `/api/tags`, `num_ctx`, keep-alive, pull status; also act as an Ollama-compatible frontend (`/api/chat`, `/api/tags`) | P (OpenAI-compatible manifests work, discovery/native API not listed) | Native Ollama provider with model discovery and optional Ollama-API facade | Core to "replace Ollama frontends" goal; many tools speak Ollama API only | M | ECO |
| 19 | Subscription OAuth breadth (CLIProxyAPI, 9router: Codex, Gemini CLI, Grok, Kimi, Kiro, Cursor) | P | RRouter has OAuth accounts. Audit which of these are supported and add the missing ones plus Kiro/Qwen free tiers | Largest community pull for this product class | M | ECO |
| 20 | Tiered combos: subscription -> cheap -> free (9router) | P | Combos and reserve exist. Add tier labels and "free-tier" flag so `cheapest` and fallback honor them | Zero-cost coding setups | S | ROUTE |
| 21 | Coding-agent setup docs/one-click config (Vercel, OpenCode, 9router) | M | Generate copy-paste config for Claude Code, Codex, Cursor, OpenCode, Cline from dashboard | Lowers time-to-first-request | S | DX |
| 22 | Zero-data-retention / data-policy flags per provider and routing filter (OR, Zen) | M | Provider metadata `retention` / `zdr`; per-key "ZDR only" restricts plan | Compliance buyers | S | GOV |
| 23 | Hierarchical budgets key/team/customer + soft/hard (Bifrost, Vercel) | P | Key and team budgets exist. Add team-level USD cap that aggregates keys, plus soft alert thresholds | Org chargeback | M | GOV |
| 24 | Budget/spend alerts and anomaly notices (Helicone, LiteLLM) | P | Webhooks exist. Emit `budget.threshold` and `provider.down` events | Operators learn before the cap hits | S | OBS |
| 25 | Sessions and per-user/custom-property attribution (Helicone, Vercel custom reporting) | M | Accept `x-rrouter-session`, `x-rrouter-user`, tags; store on usage rows; filter/group in Activity and CSV | Cost per user/feature; session trace view for agents | M | OBS |
| 26 | Log export / replay request (Helicone, Vercel) | P | Request detail exists. Add "replay against other model" and body-capture redaction controls | Debug and model comparison | M | OBS |
| 27 | Cross-provider prompt caching helper (Vercel `caching: auto`) | M | Auto-insert Anthropic `cache_control` breakpoints when client omits them; map to OpenAI prompt_cache_key | Large cost cut for agent loops | M | DX |
| 28 | MCP gateway (Bifrost, Kong, LiteLLM) | M | Proxy/aggregate MCP servers with per-key tool allowlists | Agents want one tool endpoint with governance | L | ECO |
| 29 | Multi-node HA / clustering (Bifrost enterprise, LiteLLM Redis) | M | Out of scope for one-binary SQLite; at most an optional Postgres + shared limiter mode | Only matters at team scale | L | CORE |
| 30 | Prompt management, evals (Helicone, Portkey) | S | none | | | |
| 31 | Image/video/realtime modalities (Vercel) | P | Images/audio/rerank exist. Video and `/v1/realtime` missing | Parity for multimodal apps | L | DX |
| 32 | Stateful Responses (`previous_response_id`) | M (Ollama lacks it too) | Store response chain in SQLite and re-expand for non-Responses upstreams | Codex and Responses-native clients | M | DX |
| 33 | Batch execution across providers (Portkey) | P | Only forwarded for OpenAI. Optional local emulation | Cheaper bulk work | L | DX |

## 3. Top 15 gaps, ranked for a self-hosted OpenRouter + LiteLLM + Ollama replacement

1. **Error-class-aware retry/fallback policy (row 11)**, CORE, M. Prevents wasted retries and wrong failover; every competitor documents it.
2. **Active health + auto-cooldown feeding routing (row 12)**, CORE, M. LiteLLM and OpenRouter route around failure before users hit it.
3. **Per-request provider preferences, OpenRouter-compatible (row 8)**, ROUTE, M. Biggest drop-in-migration blocker.
4. **Context-window pre-check and fallback (row 10)**, CORE, M. Constant failure mode in agent sessions.
5. **Native Ollama provider with discovery, plus Ollama-API facade (row 18)**, ECO, M. Directly serves the "replace Ollama frontends" goal.
6. **Session/user/tag attribution headers (row 25)**, OBS, M. Needed for any multi-user cost accounting.
7. **Request-level `models` fallback array and default per-key chain (row 9)**, DX, S. Cheap OpenRouter-compat win.
8. **Subscription OAuth breadth audit and additions (row 19)**, ECO, M. Largest community pull among CLIProxyAPI/9router users.
9. **Cross-provider prompt-cache breakpoints (row 27)**, DX, M. Big real cost saving for agent loops.
10. **Streaming failure hygiene: clean terminal frames and partial usage (row 15)**, CORE, M. Agents corrupt state on truncated streams.
11. **Tool-call-quality scoring (row 14)**, ROUTE, M. OpenRouter's differentiator; no self-hosted equivalent.
12. **Budget-exhaustion diversion to cheaper/local model (row 17)**, GOV, S. Graceful degradation instead of 429.
13. **Coding-agent setup snippets in the dashboard (row 21)**, DX, S. Fast onboarding; Vercel and OpenCode lead here.
14. **Conditional/percentage routing rules with versioning (row 16)**, ROUTE, L. Replaces the one-rule canary; Cloudflare's model.
15. **Retention/ZDR provider metadata and per-key restriction (row 22)**, GOV, S. Cheap and valuable for compliance-minded operators. (Session affinity beyond combos, row 13, S, is the first runner-up; MCP gateway, row 28, L, is the largest ecosystem item deferred.)

## 4. Caveats

- Vendor performance claims (Bifrost 11 us, Portkey <1ms) are unverified.
- Some pages (Cloudflare, Kong, Helicone, OpenRouter extras) were summarized thinly; entries marked (mem) need verification.
- RRouter status is read from ROADMAP only; CHANGELOG 0.41.0 may already cover some "partial" rows. Check the code or `scripts/surface-map.py` before scoping.
