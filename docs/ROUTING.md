# Routing

RRouter resolves a model string to an ordered candidate list, then dispatches with retries,
fallback and a per-account breaker.

## Model strings

- **`provider/model`** — `openai/gpt-4.1`, `claude/sonnet-4-5`, `codex/gpt-5.6-luna`.
- **`code/model`** — the provider's shorthand: `oai/gpt-4.1`, `ocg/deepseek-v4.1-flash`.
  Every provider has a short code (`oai`, `gh`, `ocg`, `ant`, …), editable in
  **Providers → Provider codes**; it is unique across compiled and operator-defined
  providers. The id and the code both resolve, so existing refs keep working.
- **`slug/code/model`** — a free-form preset group namespaces the ref with its **stable
  slug** (`main/oai/gpt-4.1`, `main/ocg/deepseek-v4.1-flash`) and still pins the
  provider. The slug is assigned when the group is created (or backfilled on migration)
  and is **immutable**, so renaming a group's display name never breaks existing client
  configs. Legacy display-name prefixes remain accepted as a fallback (resolved via
  name → slug lookup and logged once at `debug` level). Inbound group refs are
  normalized to their canonical `<slug>/<code>/<model>` form for routing while usage
  logs keep the client's literal `requested_model`.
- **`GET /api/models`** emits each row's canonical `reference` (`<slug>/<code>/<id>` for
  grouped models, `<provider>/<id>` for ungrouped models) alongside `also_matches`
  listing the other accepted spellings (`<code>/<id>`, `<provider>/<id>`, legacy group
  name prefixes, and bare `<id>`).
- **Per-key `default_group`** — an inference key may set a nullable `default_group`
  (stored as a free-form group's stable slug). When a request on that key has no explicit
  group prefix (and is not `free*`, an alias, or a combo):
  - a bare model id (`deepseek-v4.1-flash`) scopes to that group's members in layout
    order and never widens to unrelated providers (falling back to normal catalog
    resolution if the group has no member for that id);
  - an explicit `provider/model` or `code/model` keeps its pinned provider (never widens
    to another provider);
  - the group's access grants (`GroupAccess`) are enforced at admission.
- **Aliases** — a stable name (`prod-default`) mapped to one target.
- **Combos** — `combo:<name>` or a bare combo name; strategies are `fallback`,
  `round_robin` and `smart`. Combining providers is a combo, not a model row. One request
  sends at most [`RROUTER_MAX_ATTEMPTS`](CONFIG.md) attempts across the whole combo, retries
  of the same member included, so a combo with more members may end before its last one is
  tried. A member that names a model its provider's current `/models` list no longer offers
  is skipped at once, without spending an attempt, and the dashboard marks it `No longer
  offered by <provider>`; the scheduled background sync then removes it from the stored combo
  once two complete successful lists in a row lack it, writing an audit event and a log line
  for each removal. Only lists that were fetched completely decide anything: a truncated,
  paged or unreadable answer, a failed fetch, a provider that was never synced, a provider
  with several active accounts, and custom rows the operator added all leave the member
  exactly as it is. Relisting the model brings it back with no edit.
  `round_robin` starts each conversation on a member chosen from its session affinity: one
  conversation keeps its member while the combo's members and order stay the same, and
  different conversations can start on the same member.

A bare model id expands to every connected provider that serves it (unless scoped by the
key's `default_group`). Explicit `provider/model`, `code/model` and `slug/code/model`
never widen to another provider.

## Custom providers

A compiled provider is fixed; an operator-defined one adds the same three things:
an id derived from its name, a code, and a base URL speaking OpenAI Chat or Anthropic
Messages. Add it under **Providers → Provider codes → new provider**, then add an API-key
account for it. Its models are the provider's own `/v1/models` (Fetch) or operator-defined
rows, and requests route exactly like a compiled provider's. The provider's base URL is
copied onto new accounts; connections cannot clear it.

Deleting a custom provider is refused while an account still routes through it.

## Account order

Candidates are ordered by connection priority, then by `RROUTER_STRATEGY` inside each
priority group:

| Strategy | Order |
| --- | --- |
| `priority` | configured priority, stable rotation |
| `weighted` | smooth weighted round-robin over connection weights |
| `least_latency` | ascending EWMA of successful attempts |
| `cheapest` | lowest catalog price for the model; unknown prices last |

Priority always dominates across groups. A key's model mapping runs before alias/combo
resolution, so a client can keep a stable name while the operator repoints it.

## Breakers and fallback

- A retryable failure moves to the next candidate after bounded retries.
- A session stays on the account that last answered it: a success renews a
  `(session, model, team)` lease for `session_lease_ttl_secs` (default 300 s, `0` turns it
  off), and `promote_leased` moves that account to the front — but only among accounts of
  the same, lowest priority. So after a fallback between equal-priority accounts the
  session keeps using the backup until it has been idle that long, while a higher-priority
  account always leads again as soon as it is usable; the same holds inside a fallback
  combo for the member that answered.
- 401/403, 5xx and transport failures are connection-wide breaker failures, except a
  401/403 whose upstream message says the key lacks access to that one model (for example
  "not subscribed to model" or "no access to model"): that cools only `(connection, model)`
  for the same auth window, leaves the connection closed and keeps other models routing.
- A 429 cooldown is scoped to `(connection, model)`: a free-tier model limit does not block
  another model on the same account.
- Cooldowns remember the upstream status, provider and message (single line, 200 chars);
  an exhausted plan repeats the cause of the candidate that frees first.
- Exhausted plans return `429 all_candidates_cooling_down` with `Retry-After` when the
  soonest-freeing candidate was rate limited, otherwise
  `503 all_candidates_unavailable` with `Retry-After`; never 404.
- One overload answer carrying `Retry-After` pauses one `(connection, model)` for that
  hint, with `Retry-After` capped at 3600 s; it does not pause the account, so every other
  model on it keeps serving. A model that only one account serves has nothing else to fall
  to, so requests for it answer `503 all_candidates_unavailable` with `Retry-After` until
  the hint expires, while a combo with another provider's model for the same name keeps
  answering.
- The account-wide breaker opens after its failure threshold (three consecutive failures by
  default) or on a failed half-open probe; a 5xx without `Retry-After` counts towards the
  threshold but does not open it on its own. Once it is open, every model on that account is
  paused for the cooldown, and a combo whose members all belong to that account pauses as a
  whole — it has no other account to fall to — so its last member should come from another
  provider.
- A 401/403 cooldown is not a wait, and the two causes are told apart by the upstream
  message. When the provider refused the account itself, the message keeps the upstream
  cause and adds that the key or login must be renewed under Providers in the dashboard.
  When the key is fine but lacks access to that one model ("not subscribed to model", "no
  access to model", `model_not_found`), it says to enable the model for that key at the
  provider, or to drop that member from the combo. Either pause lasts `OPEN_AUTH_ERROR`
  (300 s) or the upstream `Retry-After`, whichever is longer, capped at 3600 s; the key case
  is account-wide and repeats until the credential is replaced, the model case covers that
  one `(connection, model)` until the model is enabled. When the refusal answers the
  half-open probe itself, the probe is settled and the account serves its other models at
  once; a refusal that lands on an ordinary request owning no probe leaves another
  request's half-open state alone, so the account stays half-open until a real success.
- Half-open probes bring recovered accounts back without a thundering herd.

Team-scoped keys are planned only from their own team's connections; shared instance-wide
accounts are never eligible for a team key.

## Free mode

An operator can import free-tier accounts, each with its own egress proxy, and then ask for
the reserved refs `free`, `free:<provider>`, `free/<model>` or `free:<provider>/<model>`.
They resolve before aliases and combos, expand only to free-mode accounts and only to models
discovery marked free, and rotate models and accounts — hence proxies — per request so a
pool of accounts reaches the providers' per-account limits later. Priority, allowlists,
request policy, quotas and the breaker/429 cooldown keep their usual precedence; the
per-account `free_rpm` window only reorders accounts and never refuses a request. See
[Free mode](FREE_MODE.md).

## Capability endpoints

`/v1/search`, `/v1/rerank` and `/v1/embeddings` route through the same planner — key
mapping, allowlist, admission, priority, strategy and account failover — but only some
providers can answer each one, so candidates that cannot are dropped.

| Endpoint | A provider qualifies when | Refused otherwise |
| --- | --- | --- |
| `/v1/search` | the compiled native-search list names it: `claude`/`anthropic`, `openai`, `codex`, `xai`, `gemini`. A provider id alone expands to its default search model | `501` before any plan |
| `/v1/rerank` | a community manifest declares `rerank_url` (`cohere`, `jina` today) | no plan candidate |
| `/v1/embeddings` | its default dialect is OpenAI Chat or OpenAI Embeddings | `501` |

Each endpoint falls back in the same order: a client's `model` (or, for search, `model` or
`provider`) wins; otherwise the operator's stored default for that capability is used,
routed exactly like a client ref; otherwise the endpoint keeps its own missing-model answer.
See [API → Capability defaults](API.md#capability-defaults) and
[Compression](COMPRESSION.md) for the input/output trimming that runs before the plan.

## Headers and traces

Every `/v1` response carries `x-request-id` and `x-trace-id`. The request id links the usage
row and each attempt; see [Observability](OBSERVABILITY.md).
