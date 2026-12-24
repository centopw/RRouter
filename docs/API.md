# API

All inference endpoints accept the same model string. The protocol decides the wire shape;
the model decides where it routes.

## Inference

| Path | Dialect |
| --- | --- |
| `POST /v1/chat/completions` | OpenAI Chat Completions |
| `POST /v1/responses` | OpenAI Responses (Codex-style) |
| `POST /v1/messages` | Anthropic Messages |
| `POST /v1/embeddings` | OpenAI Embeddings |
| `POST /v1/messages/count_tokens` | Anthropic token counting (forwarded) |
| `POST /v1/responses/compact` | OpenAI/Codex compaction (forwarded) |
| `GET /v1/models` | catalog + upstream + custom models |
| `GET /v1/models/{id}` | one model object, or OpenAI-shaped 404 |
| `POST /v1/images/generations` | forwarded when the provider declares images |
| `POST /v1/audio/speech` | forwarded; audio bytes relayed with upstream content-type |
| `POST /v1/audio/transcriptions` | multipart forwarded verbatim |
| `GET /v1/audio/voices` | forwarded when declared |
| `POST /v1/rerank` | canonical rerank, forwarded when declared |
| `POST /v1/search` | provider-native web search, routed through the same planner |
| `GET /v1/models/search` | connected providers with a native search surface |
| `/v1/files*` | provider file API forwarded; 501 when unsupported |
| `/v1/batches*` | provider batch API forwarded; 501 when unsupported |
| `GET /v1/context/{id}` | full text of a Context Mode cut, same key, `?q=` or `?offset=`; `text/plain`, at most 3500 bytes ([COMPRESSION.md](COMPRESSION.md#retrieval-endpoint)) |

`/v1/messages/count_tokens` and `/v1/responses/compact` are provider-native shapes the
canonical request cannot represent. A provider without the endpoint answers `501` in its
dialect's error envelope. Codex's subscription backend does not serve `/responses/compact`;
an OpenAI API-key connection does.

Provider-native **server compaction** works on both native surfaces:

- `POST /v1/responses/compact` forwards OpenAI's compaction body and response.
- `POST /v1/responses` with a trailing `compaction_trigger` input item and
  `x-codex-beta-features: remote_compaction_v2` (Remote Compaction V2) forwards the opaque
  `compaction` output item byte-for-byte. The stream is still decoded for usage and
  guardrails, but the encrypted item is re-emitted verbatim rather than rebuilt.
- `POST /v1/messages` forwards Anthropic's compaction beta fields unchanged:
  `context_management.edits[].type = "compact_20260112"` (threshold) or the top-level
  `compaction` parameter with beta `compact-2026-09-04` (on-demand). The client's
  `anthropic-beta` header is merged with the gateway's own flags; the request body is not
  rebuilt, so the signed compaction block survives round trips. These are not local
  summarization: the provider writes the summary and bills its extra sampling step.

`GET /v1/models` lists only enabled models from connected providers. A disabled model is
absent; re-enabling restores it. `/v1/models/{id}` returns 404 for a disabled or unroutable
model.

The response remains an OpenAI list. It adds grouping metadata from the instance's default
model preset: every entry carries `group` (a group id) and the top level carries an ordered
`groups` array (`id`, `name`, `provider`, `position`). Models without an explicit group are
in an implicit provider bucket (`provider:<provider>`). The default preset is also the
discovery policy: an item hidden in it, or a group toggled off, is omitted from `data` and
`groups`; `auto_include_new: false` drops models the preset never names. Routing is
unaffected, so hidden models still work when a client names them explicitly. A client that
ignores `groups` still reads a normal OpenAI `data` list.

Every entry is identified by the route a client should use: a free-form group's name plus
the provider code and model id (`main/ocg/deepseek-v4.1-flash`), the provider code for a
provider bucket (`ocg/...`), or the bare alias/combo name. The provider code is its
editable shorthand (defaults: `oai`, `gh`, `ocg`, `ant`, …), unique across compiled and
operator-defined providers; the long id also resolves in a request, so older refs keep
working. The provider segment pins
the row; combining providers is a combo's job. A shared id lists once per provider. Each
provider entry also carries `model` with the bare id, so a client never has to split the id.

Group access is opt-in. A group with no `access` object is open to everyone; otherwise
`/v1/models` omits it (and its models) unless the caller's key, key team or key owner is
granted, and a `<group>/...` ref answers `403` for an ungranted caller.

```sh
# Open the group to everyone, or restrict it to identities:
curl -X PUT http://127.0.0.1:20128/api/model-groups/g-main/access \
  -H "Content-Type: application/json" \
  -d '{"keys":["<key-uuid>"],"teams":[],"users":[]}'
curl -X PUT http://127.0.0.1:20128/api/model-groups/g-main/access \
  -H "Content-Type: application/json" -d '{"all":true}'
```

A gateway key can carry `owner_user_id` (a user uuid), so user-targeted grants match the
key's owner. Existing keys are ownerless until set.

Every entry also carries the registry's model metadata, so a client can choose a model
without a second lookup. Unknown fields are omitted, never invented:

| Field | Meaning |
| --- | --- |
| `id` | `<group>/<code>/<model>` for a free-form group, `<code>/<model>` for a provider bucket, or the alias/combo name. |
| `model` | Bare model id for provider entries (absent on aliases and combos). |
| `name` | Operator/provider display name. |
| `context_window`, `context_length` | Context window in tokens (both spellings). |
| `max_output_tokens`, `max_completion_tokens` | Output cap in tokens (both spellings). |
| `input_modalities` / `output_modalities` | Derived from the capability flags: `text`, `image`, `pdf`, `audio`, `video`. |
| `capabilities` | The nine flags in camelCase (`vision`, `pdf`, `audioInput`, `videoInput`, `imageOutput`, `audioOutput`, `search`, `tools`, `reasoning`), plus `contextWindow`/`maxOutput` and provider-native reasoning keys such as `thinkingFormat`. |
| `effort` | Provider-published reasoning levels (`supported_levels`, `default_level`). |
| `reasoning` | Normalized thinking options: `supported_efforts`, `default_effort`, `default_enabled`, `supports_max_tokens`, `mandatory`. See [Thinking effort](REASONING.md). |
| `api_capabilities` | Provider-published API quirks (for example Anthropic message rules). |
| `deprecated` | Present and `true` when the catalog marks the family retired. |

Limits, modalities, `effort` and `api_capabilities` are stored from the provider's own
`/models` response when it publishes them (DeepSeek and 9router-style gateways do), and are
overlaid by the models.dev sync and operator-defined rows. An id-only provider list (OpenAI)
gets enrichment only from those sources. Aliases borrow their target's metadata; a combo
advertises the conservative intersection of its members (smallest context/output, capability
flags every member has) and omits metadata when a member cannot be resolved.

`GET /v1/models/{id}` returns the same object for one routable id (with no `group`).

## Provider codes and custom providers (admin)

`GET /api/models/providers` lists every provider with its `code`, `custom` flag, dialect and
(when operator-defined) `base_url`.

`GET /api/models/providers/{id}/icon` returns the icon of an operator-defined provider's own
site, or `404` when it has none ([ADR 0109](decisions/0109-provider-site-icons.md)).

| Endpoint | Body | Effect |
| --- | --- | --- |
| `PATCH /api/models/providers/{id}` | `{"code":"ocg"}` | Rename the shorthand. Codes are unique across compiled and custom providers and 1–16 characters of `a-z 0-9 - _ .`; `400` when taken. |
| `POST /api/models/providers` | `{"name":"Acme","code":"acme","base_url":"https://api.acme/v1","dialect":"openai"}` | Create an operator-defined provider. `code` is optional (derived from the name); `dialect` is `openai` or `anthropic`. The id is a slug of `name`, de-duplicated. |
| `DELETE /api/models/providers/{id}` | — | Delete an operator-defined provider. Refused while an account still uses it; its model rows are removed. |

A new custom provider has no account yet: add one with `POST /api/connections` using its id.
The account inherits the provider's base URL (the connection's own `base_url_override` still
wins), and its models come from Fetch or `POST /api/models/custom`. A provider that signs its
requests with a key needs `credentials.api_key`: `POST /api/connections` answers `400` naming
the field and showing an example body when it is absent, because an account without a key
never serves a request. Local providers (Ollama), keyless ones (Qoder), anonymous-free ones
(OpenCode) and OAuth providers save without a key.

## Web search

`POST /v1/search` runs a provider's own hosted search tool and returns one answer with
ordered citations. It uses the same model string, planner, credentials, account failover,
key limits and usage accounting as chat: a provider id expands to its default search model,
`provider/model` pins one, and a combo or alias chains providers.

| Field | Required | Notes |
| --- | --- | --- |
| `model` or `provider` | yes | Provider id (`claude`), `provider/model`, alias or combo. Both names are accepted; they must agree when both are sent. |
| `query` | yes | Search prompt, at most 8 KiB. Trimmed. |
| `max_results` | no | 1–20, default 5. Caps returned citations; the model may have read more pages. |
| `search_type` | no | Only `web`, the default. Provider-native search is not a news/X-firehose API. |
| `domain_filter` | no | At most 10 domains. Anthropic and Responses providers get their native domain filter; Gemini receives the same restriction in the prompt. |

```sh
curl -s http://127.0.0.1:20128/v1/search \
  -H "Authorization: Bearer sk-rr-..." \
  -H "Content-Type: application/json" \
  -d '{"model":"claude","query":"What changed in Rust 1.90?","max_results":3}'
```

```json
{
  "provider": "claude",
  "model": "claude-sonnet-4-5",
  "query": "What changed in Rust 1.90?",
  "results": [
    {
      "title": "Announcing Rust 1.90.0",
      "url": "https://blog.rust-lang.org/...",
      "snippet": "Rust 1.90 was released.",
      "position": 1,
      "score": null,
      "published_at": "2026-01-01T00:00:00Z",
      "favicon_url": null,
      "content": null,
      "metadata": {},
      "citation": {"provider": "claude", "retrieved_at": 1794312000, "rank": 1}
    }
  ],
  "answer": {"source": "claude", "model": "claude-sonnet-4-5", "text": "Rust 1.90 was released."},
  "usage": {"queries_used": 1, "search_cost_usd": 0, "input_tokens": 120, "output_tokens": 40, "llm_tokens": 160},
  "metrics": {"total_results_available": null, "returned_results": 1},
  "errors": []
}
```

Native search surfaces:

| Provider ids | Wire surface | Default model |
| --- | --- | --- |
| `claude`, `anthropic` | Messages API with `web_search_20250305` | `claude-sonnet-4-5` |
| `openai`, `codex`, `xai` | Responses API with the `web_search` tool | `gpt-5-mini`, `gpt-5.6-luna`, `grok-4` |
| `gemini` | `generateContent` with `google_search` grounding | `gemini-2.5-flash` |

A provider with no native search is removed from the plan. If no candidate remains, the
route answers `501` without calling upstream. Search tokens are written to the normal usage
row and priced from the model registry; the search tool's own per-call fee is not priced by
the gateway.

`GET /v1/models/search` lists connected search providers for clients that discover
capabilities at runtime (`kind` is `webSearch`, and `default_model` is the provider-only
default).

## Capability defaults

Search, rerank and embeddings each accept one stored default — a `provider` or
`provider/model` ref, edited on the dashboard's Search, Rerank and Embeddings pages or with
`PUT /api/settings`. It is used only when the client omits the field, and it never
overrides a client value. Resolution order:

```
request model/provider  >  stored default  >  the endpoint's own 400
```

- `POST /v1/search` — the default applies only when the body has neither `model` nor
  `provider`. Partial bodies are untouched, so `{"provider":"jina"}` keeps its own answer
  and `{"model":123}` still fails validation.
- `POST /v1/rerank` and `POST /v1/embeddings` — the default applies only when `model` is
  absent (not `null`, not a non-string). The model it supplies is routed exactly like a
  client-sent one: key mapping, allowlist, admission and planning all apply.
- With no default stored, the endpoint answers as before: `400` for a missing model, and
  `501` when the routed provider does not serve the endpoint (`/v1/search` with a provider
  that has no native search surface, `/v1/rerank` with no plan candidate, `/v1/embeddings`
  on a provider whose dialect is neither OpenAI Chat nor OpenAI Embeddings).

In the dashboard, the **Default** field appears above the providers on each capability
page. Save a reference there, or empty the field and choose **Clear default**. Open a
provider to view its accounts and send a test request with an inference key.

A stored value must be a non-empty, already-trimmed string of at most 200 characters;
`null` clears the slot. `PUT /api/settings` deep-merges the block, so naming one capability
keeps the other two, and a number, empty, padded or over-long value answers `400`.

```sh
curl -s http://127.0.0.1:20128/api/capabilities -H "x-admin-token: <admin token>"
```

```json
{
  "defaults": { "search": "claude", "rerank": null, "embeddings": "openai/text-embedding-3-small" },
  "providers": {
    "search": [
      { "provider": "claude", "display": "Claude (Anthropic OAuth)", "default_model": "claude-sonnet-4-5", "connected": true, "accounts": 2 }
    ],
    "rerank": [
      { "provider": "jina", "display": "Jina AI", "default_model": null, "connected": false, "accounts": 0 }
    ],
    "embeddings": [
      { "provider": "openai", "display": "OpenAI", "default_model": null, "connected": true, "accounts": 1 }
    ]
  }
}
```

`GET /api/capabilities` is admin-only. `providers.<capability>` mirrors the gates the
request path applies, so a ref the page suggests can actually be served (see
[Routing](ROUTING.md#capability-endpoints)): search by the compiled native-search list,
rerank by `rerank_url` in a community manifest, embeddings by an OpenAI Chat or OpenAI
Embeddings provider. `accounts` counts active connections (`connected` is `accounts > 0`);
a disabled account keeps its row in the store but serves nothing, so it does not count.
Rows are sorted by display name, then provider id.

## Admin

`/api/*` is the admin surface: providers, keys, models, presets, teams, webhooks, evals,
usage, settings and quota pings. It answers loopback callers only; a non-loopback
deployment sets `RROUTER_ALLOW_REMOTE_ADMIN=true` *and* `RROUTER_ADMIN_TOKEN`, and every
admin request off loopback then needs that token. See [Security](SECURITY.md).

Usage reads are aggregated in SQL:

A request refused by authentication is answered but not logged to `usage`: missing or
invalid key, a disabled or expired key, and a key used at the wrong scope all return their
`401`/`403` with `x-request-id`, yet write no usage row and no access line. There is no
caller to attribute a row to, and one row per rejected attempt would let anyone who can
reach a `/v1` route grow the database. Those refusals are visible in the `request failed`
log line and counted in `rrouter_requests_total{status}`; `GET /api/usage/{id}` therefore
has nothing to return for a rejected request.

| Query | Answers |
| --- | --- |
| `GET /api/usage?hours=&limit=&before=&before_id=&provider=&model=&key_id=&team_id=&status=&session_id=&end_user=&tag=` | request log: id, endpoint, method/protocol, tokens, cache, latency, status, requested model, finish reason, reasoning effort/tokens, client session, end user and tag. `provider`, `model`, `key_id` (uuid), `team_id` (uuid), `status` (`2xx` or `error`), `session_id`, `end_user` and `tag` narrow the rows, and the three attribution parameters also filter the CSV export; `hours` is 1–8760; `limit` is 1–1000 (default 50), `before` and `before_id` page with the `next_before`/`next_before_id` the previous page returned |
| `GET /api/usage/series?hours=&bucket=5m\|minute\|hour\|day&team_id=` | per-bucket requests, errors, tokens, cache, latency; `minute` is one row per clock minute, the other widths are five minutes, one hour and one day; `team_id` (uuid) scopes the series to one team |
| `GET /api/usage/series?by=model` | the same buckets split per model; `connection_id=<uuid>` narrows either series to one account |
| `GET /api/accounts/usage` | each active account's provider-reported subscription windows (`id`, `used_percent`, `window_seconds`, `resets_at`) |
| `GET /api/accounts/usage/{id}/history?window=<window_id>` | the sampled curve of one window: `{day, used_percent}` per UTC day, the day's peak, oldest first, at most 31 points; `window` is required and an unknown account is `404` |
| `GET /api/usage/summary?hours=&group_by=&team_id=&limit=&session_id=&end_user=&tag=` | per-model totals; omit `hours` for all time. `group_by=connection` splits per account; `group_by=session\|end_user\|tag` returns attribution totals (`value`, `requests`, `errors`, tokens, `cost_micros`, `avg_latency_ms`) and accepts `session_id`, `end_user` and `tag` plus `limit` (at most 500 groups); `team_id` (uuid) scopes the answer to one team |
| `GET /api/usage/context-waste?hours=&team_id=&key_id=&client=` | wasted context for the window (default 168 hours, `hours` is 1–8760): `team_id` (uuid) scopes like the summary, `key_id` (uuid) and `client` narrow the findings; with context analytics off every count is `0` and every array empty |
| `GET /api/usage/export.csv?hours=&provider=&model=&key_id=&team_id=&status=&session_id=&end_user=&tag=` | the same filters as the log, streamed CSV; `limit`, `before` and `before_id` do not page the export |
| `GET /api/usage/{id}` | one request plus its candidate attempts |
| `DELETE /api/usage/{id}` | delete one request-log row by row id or request id; `204` on success, `404` when absent, audited as `log_deleted`. Its attempts and captured bodies are removed in the same transaction |
| `GET /api/usage/{id}/capture` | the stored request headers/body and response body for one request, or `captured: false` when capture was off |
| `POST /api/usage/{id}/replay` | run a captured request again through the gateway against another model: `{"model": "...", "stream": false}`. Answers `200` once the replay has run, with `request_id` of the replay, `replay_of`, `model`, `original_model`, `status` (the gateway's status for the replay), `response` and `original_response`. The replay is an ordinary in-process gateway request, so routing, budgets, captures and usage accounting apply, and its usage row is tagged `replay_of=<id>`. Refuses with `409` and code `capture_missing`, `capture_redacted`, `capture_truncated` or `capture_unreplayable` when the stored body cannot be replayed; `/api/usage/requests/{id}/replay` is an alias |
| `GET /api/audit?kind=&category=&limit=&before=` | audit trail newest first, at most 500 rows: `limit` is 1–500 (default 100, outside that range it is clamped), `before` is the `id` to page below, `category` is `all`, `auth`, `keys`, `providers` or `routing` and `kind` matches one event kind exactly |
| `GET /api/system/logs?after=&limit=` | the in-memory system log: the latest `limit` entries newer than `after`, oldest first, `after` being the last `id` already seen (default 0), and `limit` a whole number from 1 to 2000, default 500, clamped to that range; the answer also carries `capacity` |
| `GET /api/connections?provider=&team_id=` | connection rows without credentials; `provider` and `team_id` (uuid) narrow the list |
| `GET /api/keys?team_id=` | api keys with their spend and models; `team_id` (uuid) narrows the list to one team |
| `GET /api/evals/runs?suite_id=` | recent eval runs newest first with their result counts; `suite_id` (uuid) narrows the list to one suite |
| `GET /api/combos` | combinations with their `members`; each member carries `listing` as `{state, provider}`, where `state` is `listed`, `missing` (the provider's model list no longer has it), `custom_only` (an operator custom row the provider's list lacks) or `unknown`, and `provider` names the provider to show |

A numeric parameter that has a range (`hours`, `limit`) must be a whole number inside it, and
`before` and `before_id` are any whole number; `bucket`, `group_by`, `status`, `key_id` and
`team_id` must be one of the values the endpoint accepts. Anything else answers `400` naming
the parameter and the accepted form, instead of falling back to a default: a bad `hours`,
`limit`, `before` or `before_id` also names the value sent, and so does a bad `bucket` or
`group_by`, while `status`, `key_id` and `team_id` name only the parameter and the accepted
form. An empty value counts as absent. `/api/audit` and `/api/system/logs` clamp their `limit`
to the range their rows give instead, and an unparseable value there is still a `400`.

### Unknown and misspelled fields

The read endpoints that take filters refuse a query parameter they do not read, and return
nothing, instead of ignoring it and answering `200` with unfiltered data: `GET /api/usage`,
`/api/usage/series`, `/api/usage/summary`, `/api/usage/context-waste`,
`/api/usage/export.csv`, `/api/audit`, `/api/system/logs`, `/api/compression/stats`,
`/api/evals/runs`, `/api/connections`, `/api/accounts/usage/{id}/history`, `/api/keys` (only
`team_id`) and `/api/free-mode` (only `refresh`). The answer is `400` that names the refused
parameter and lists the ones the endpoint really reads, echoing only the name and never its
value:

```json
{"error":{"message":"stauts is not a filter of GET /api/usage; nothing was returned. Use any of hours, limit, before, before_id, provider, model, key_id, team_id, status, session_id, end_user, tag","type":"invalid_request_error"}}
```

The write endpoints that create or change an object refuse a field they do not read, and
write nothing, instead of answering `200` and ignoring it: `POST /api/connections` and
`PATCH /api/connections/{id}` (including the names inside `credentials`, where the address
is `base_url_override` and not `base_url`), `POST /api/combos`, `POST|PUT /api/aliases`,
`POST /api/models/custom` (including the names inside `capabilities`),
`POST /api/teams` with `PATCH /api/teams/{id}`, `POST /api/model-presets` with
`PATCH /api/model-presets/{id}`, `PUT /api/model-presets/{id}/layout`,
`POST /api/model-presets/{id}/duplicate`, `PUT /api/model-groups/{id}/access`,
`POST /api/evals/suites` with `PATCH /api/evals/suites/{id}`,
`POST /api/evals/suites/{id}/cases`, `POST /api/evals/runs`, and `POST /api/webhooks`
with `PATCH /api/webhooks/{id}`. The answer is `400`, names the refused
field, says nothing was written, and lists the fields the endpoint really honours:

```json
{"error":{"message":"base_url cannot be set while creating a connection, so no connection was created; remove it or check the spelling. Creating a connection accepts provider, auth_type, name, team_id, credentials, email, proxy, proxy_url, free_mode, free_rpm, priority, weight","type":"invalid_request_error"}}
```

Creating accepts only what creation honours, so `base_url_override` at the top level of a
connection is refused with the `credentials.base_url_override` form shown instead, and
`is_active`, `last_error` or a `GET`-only name is refused rather than dropped. Changing an
object still accepts the names `GET` returns for it (`id`, `created_at`, `members`,
`has_api_key` and the rest) and ignores them, so reading one value, editing it and sending
the whole object back keeps working for `PATCH /api/connections/{id}`, `PATCH
/api/teams/{id}`, the `POST /api/combos` upsert, `PATCH /api/model-presets/{id}` (its
`layout` is one of those read-only names: it changes on `PUT /api/model-presets/{id}/layout`
alone), `PATCH /api/evals/suites/{id}` and `PATCH /api/webhooks/{id}`.

Provider settings inside a connection go in `credentials.extra` — the form the provider
errors name — and the flat form is the same object:

```json
{"provider":"qoder","credentials":{"api_key":"dt-…","extra":{"user_id":"u-1"}}}
{"provider":"google-antigravity","credentials":{"extra":{"project_id":"p-1","user_id":"u-1"}}}
```

`credentials.extra` accepts `project_id`, `copilot_token_url`, `user_id`, `machine_id`,
`email`, `resource_url`, `chatgpt_account_id` and `account_id`. `PUT /api/settings` is
covered by the same rule, nested blocks included: a name the server does not know answers
`400` with the name it refused and the names it accepts, and nothing is saved — for the
top level and for `compression`, `doctor` and `capability_defaults` alike. A name that is
already stored — from an older build, or a database written before this rule — is still
accepted, so a `GET /api/settings` reply can be sent straight back unchanged. The import
endpoints are unchanged.

Request/response capture is opt-in (`capture_bodies`, default off) and edited on
`/settings/runtime`. While it is on, the proxy stores up to 64 KiB of each body — request
as the client sent it, response as the client received it, including SSE frames — with
the values of `authorization`, `x-api-key`, `api-key` and `cookie` redacted. Captured rows
are pruned by `capture_retention_days`, which follows the usage window until it is set, and
deleted with their usage row. The 4 KiB blocks those rows share are pruned on the same cutoff
and survive while a kept capture still lists them. Replay refuses a stored
body that was truncated, was not JSON, or already carries redaction placeholders
(`[redacted]`, `[email]`, `[phone]`, `[card]`, `[secret]`): sending placeholders upstream
would answer a different question than the original. A streamed capture is replayed
buffered (`stream` is forced to `false`) so both responses can be compared whole.

### Retention and clean-up

The stores that grow with traffic are pruned by one sweep, and both the limits in force and
the runs it made can be read back.

| Query | Answers |
| --- | --- |
| `GET /api/settings/retention` | admin only: the five limits in force with the source of each, whether a run is in progress, when the next automatic run is due, and the recorded runs, newest first |
| `POST /api/settings/retention/sweep` | admin only: run one sweep now and answer its counts; `409` while a run already holds the slot, `503` while the gateway shuts down, each with an `error.code` naming the reason |

```json
{
  "limits": {
    "usage": { "days": 30, "source": "settings" },
    "attempts": { "days": 30, "source": "usage" },
    "captures": { "days": 7, "source": "settings" },
    "audit": { "days": 30, "source": "usage" },
    "system_logs": { "days": 0, "source": "default" }
  },
  "active": false,
  "next_due_at": 1766563200,
  "runs": [
    {
      "started_at": 1766476800,
      "finished_at": 1766476831,
      "trigger": "automatic",
      "removed": { "usage": 4120, "attempts": 3988, "captures": 1204, "audit": 12, "cache": 5, "sessions": 3 },
      "errors": { "captures": "delete failed: database is locked" }
    }
  ]
}
```

`days` is how long a store keeps rows; `0` keeps them forever. `source` names where the value
came from: `settings` for a key stored by `PUT /api/settings`, `config` for the usage window
read from the config file or `RROUTER_USAGE_RETENTION_DAYS`, `usage` for a store whose own key
is null and therefore follows the usage window, and `default` when nothing set it.

| Limit | Settings key | Follows when the key is absent |
| --- | --- | --- |
| `usage` | `usage_retention_days` | the config file's `RROUTER_USAGE_RETENTION_DAYS` |
| `attempts` | `attempts_retention_days` | the usage window |
| `captures` | `capture_retention_days` | the usage window |
| `audit` | `audit_retention_days` | the usage window |
| `system_logs` | `system_log_retention_days` | nothing: `0`, keep |

Days outside `0`–`3650` answer `400 <key> must be a whole number of days between 0 and 3650`,
and `null` clears the key so the store follows the fallback in the table again.

`runs` holds the last 20 finished runs, newest first, with unix-second timestamps and a
`trigger` of `manual` or `automatic`. `removed` gives the rows deleted per store — a store it
omits removed nothing — and `errors` gives one plain sentence per step that failed, under the
step's own name. Three names there are not stores: `settings` means the limits could not be
read and nothing was deleted by age, `shutdown` means the gateway stopped the run partway, and
`lease` means another instance took the lease and this run stopped at that step. `active`
is true while a run is in progress, and `next_due_at` is when the next automatic run is due, in
unix seconds, or `null` while a run is in progress.

`POST /api/settings/retention/sweep` answers the counts a run records — `usage`, `compression`,
`context`, `doctor`, `attempts`, `captures`, `capture_orphans`, `audit`, `system_logs`, `cache`
and `sessions` — next to `errors`, the same per-step map a recorded run carries, and is
audited as `retention_swept`. Refusals carry the admin error object — `error.message`,
`error.type` and `error.code` — whose code names the reason the run did not start:
`409` with code `retention_running` and the message `a retention run is already in progress;
wait for it to finish, its result appears under Settings > Runtime` while a run holds the slot
in this process; `409` with code `retention_running_elsewhere` and the message `another
instance is running the cleanup, wait for it` while another replica runs one (that lease needs
Redis, the only cross-replica exclusion there is); and `503` with code `shutting_down` and the
message `the gateway is shutting down, try again once it is back`.

### Compression stats

`GET /api/compression/stats?hours=&team_id=` aggregates the `compression_events` rows the
proxy writes for each request whose body compression actually changed. The counters are
tool-result text bytes, never whole-request bytes; the token figure is an estimate. See
[Compression → Effectiveness](COMPRESSION.md#effectiveness).

| Parameter | Default | Notes |
| --- | --- | --- |
| `hours` | `168` | window in hours, clamped to `1`–`8760`; a non-numeric value answers `400` |
| `team_id` | none | a uuid, scoped exactly like `GET /api/usage/summary`: an admin may name any team, a reader only one they belong to (`403` otherwise) |

```json
{
  "hours": 168,
  "requests": 1204,
  "rtk_requests": 1103,
  "rtk_before": 18400000,
  "rtk_after": 5100000,
  "rtk_saved": 13300000,
  "rtk_saved_tokens_estimate": 3325000,
  "caveman_requests": 640
}
```

| Field | Meaning |
| --- | --- |
| `hours` | the window applied, after the clamp |
| `requests` | rows recorded — RTK removed something, Caveman injected, or both |
| `rtk_requests` | rows with `rtk_before > 0`, where the token saver dropped something |
| `rtk_before`, `rtk_after` | tool-result text bytes the token saver saw and produced |
| `rtk_saved` | `rtk_before - rtk_after`, saturating at zero |
| `rtk_saved_tokens_estimate` | `rtk_saved / 4` — an estimate, not a tokenizer run |
| `caveman_requests` | rows where the style instruction was appended |

`rtk_requests` and `caveman_requests` are subsets of `requests` and do not sum to it. The
rows have no retention setting of their own: they follow the usage cutoff.

### System resources

`GET /api/system/resources` answers what the running service itself consumes, behind the
same admin gate as `/api/system`. One background sampler reads the counters every
`interval_secs` seconds (10) and keeps the last hour of samples in memory — at most a few
hundred KB, restarted empty on every boot, and never shared between replicas: each replica
reports itself.

```json
{
  "sampled_at": 1766000000,
  "interval_secs": 10,
  "scope": "container",
  "cpu": {"percent_of_limit": 12.5, "cores_used": 0.25, "limit_cores": 2.0, "host_cores": 8, "throttled_percent": 0.0},
  "memory": {"used_bytes": 25165824, "limit_bytes": 536870912, "process_rss_bytes": 25165824, "process_peak_bytes": 41943040},
  "network": {"received_bytes_total": 1048576, "sent_bytes_total": 524288, "received_per_sec": 12.5, "sent_per_sec": 6.25},
  "disk_io": {"read_per_sec": 0.0, "written_per_sec": 4096.0},
  "process": {"uptime_secs": 7200, "threads": 18, "open_files": 42, "open_files_limit": 1048576, "requests_in_flight": 3},
  "storage": {
    "data_dir": {"path": "/data", "used_bytes": 52428800, "disk_free_bytes": 107374182400, "disk_total_bytes": 536870912000},
    "database": {"backend": "sqlite", "total_bytes": 8388608, "connections": 9, "max_connections": null,
      "tables": [{"name": "usage", "bytes": 4194304, "rows": 120000}]}
  },
  "redis": null,
  "history": [{"at": 1766000000, "cpu_cores": 0.25, "memory_bytes": 25165824, "received_per_sec": 12.5, "sent_per_sec": 6.25}]
}
```

A value that cannot be read on this platform is `null` — never `0`, never a failed reply.

| Field | Source |
| --- | --- |
| `cpu.cores_used` | container: cgroup `cpu.stat` `usage_usec` over the window; process scope: `utime + stime` from `/proc/self/stat` over the window; `ps -o %cpu` on macOS |
| `cpu.host_cores` | `sysconf(_SC_NPROCESSORS_ONLN)`: the machine's online CPUs, not the cgroup quota or the CPU affinity, so a container capped at 2 vCPU still sees the host's core count; `null` when the call fails |
| `cpu.limit_cores` | container only: cgroup v2 `cpu.max` or v1 `cpu.cfs_quota_us`/`cpu.cfs_period_us`; `null` when `max`, and `null` in process scope, where a host cgroup is not a limit on this process |
| `cpu.percent_of_limit` | `cores_used / limit_cores`, `null` when there is no limit |
| `cpu.throttled_percent` | container only: `throttled_usec` over the window as a share of wall time, capped at 100; `null` in process scope |
| `memory.used_bytes` | container: cgroup `memory.current` minus `inactive_file` (what `kubectl top` reports); process scope: `VmRSS` from `/proc/self/status` |
| `memory.limit_bytes` | container only: `memory.max` / `memory.limit_in_bytes`; `null` when unbounded or in process scope |
| `network.*` | `/proc/net/dev` summed without `lo`; `null` on macOS |
| `disk_io.*` | `/proc/self/io` `read_bytes`/`write_bytes` over the window; `null` on macOS |
| `storage.data_dir` | `path` is the configured data directory, disk figures come from `statvfs`/`statfs`; `used_bytes` is a walk of that directory (cached 60 s, `null` past 100 000 entries) |
| `storage.database` | SQLite `page_count * page_size` plus the `-wal` file — `total_bytes` is `null` when the main file's size is unknown, even if a WAL file exists — per-table sizes from `dbstat` when compiled in and the file is under 65 536 pages, row counts from `sqlite_stat1`; Postgres `pg_database_size`, `pg_total_relation_size`, `reltuples`, `pg_stat_activity` |
| `process.threads`, `open_files`, `open_files_limit` | `/proc/self/status`, `/proc/self/fd`, `/proc/self/limits`; `open_files` from `/dev/fd` on macOS |
| `process.requests_in_flight` | permits taken from `max_concurrency`, `null` when concurrency is unbounded |
| `redis` | `INFO` on the configured `RROUTER_REDIS_URL`; `null` when no Redis is configured, and also when the configured Redis does not answer within 2 s |

The network totals are the interface counters as the kernel keeps them: **bytes since the
network interface (or, in a container, the network namespace) came up**, not since the
gateway started. A long-lived host shows large totals and a gateway that restarted an hour
ago shows the same ones; `received_per_sec` and `sent_per_sec` are what describe the gateway
itself. Loopback is excluded, so `/proc/net/dev`'s `lo` traffic does not inflate the figure.

`storage.database.connections` counts **every client of that database**, not only this
gateway: for Postgres it is `pg_stat_activity` filtered to `current_database()`, so psql
sessions, migration jobs, monitoring agents and other replicas are included, and the gateway's
own pool is just part of the number. SQLite has no server to ask, so it reports the gateway's
own connections: the read pool plus the writer.

Database sizes are cached for 60 s, so opening the page does not re-measure on every
request.

`scope` says what the counters describe. `container` means the gateway was recognised as
running inside one, from the filesystem alone: `/.dockerenv`, `/run/.containerenv`, a
`docker`/`kubepods`/`containerd`/`lxc`/`podman`/`libpod` path in `/proc/self/cgroup` or
`/proc/1/cgroup`, or a cgroup v2 root that is the process's own (`0::/` with no
`system.slice`/`init.scope`/`user.slice` and a PID 1 that is not an init). An environment
variable is not evidence: `KUBERNETES_SERVICE_HOST` can be set for a process that is not in
a container, and a real pod is recognised by its cgroup path or its private cgroup root
anyway. The network
figures are then that container's own namespace. `process` means a bare host or macOS, and
then CPU and memory are this process alone — `utime + stime` from `/proc/self/stat` and
`VmRSS` from `/proc/self/status` — with no cgroup usage, limit or throttling: on a host the
resolved cgroup can be the machine root or a slice shared with other processes (an
unreadable `/proc/self/cgroup` resolves to the root), and attributing those figures to the
gateway would be a guess. The network figures are the whole host's.

The same figures feed the Prometheus output at `/metrics` as gauges, and an unknown value is
left out of the exposition rather than published as `0`:

| Gauge | Meaning |
| --- | --- |
| `rrouter_process_cpu_cores` | CPU cores over the last sample window |
| `rrouter_memory_used_bytes` | memory in use: the container's working set with inactive file cache excluded, or `VmRSS` in process scope |
| `rrouter_memory_limit_bytes` | memory limit, absent when unbounded |
| `rrouter_network_received_bytes_total` | bytes received on non-loopback interfaces |
| `rrouter_network_sent_bytes_total` | bytes sent on non-loopback interfaces |
| `rrouter_database_bytes` | bytes the database occupies, SQLite WAL included |

## Unknown paths

A path the gateway does not serve answers `404` with the OpenAI-shaped error object and
`code: "endpoint_not_found"`, whatever the method — a `405` means the path exists and only
its method was wrong. A client whose base URL lacks `/v1` (so it posts to
`/chat/completions`) gets that `404` with a message naming the path and the base URL to set,
`<host>/v1`; a base URL that already ends in `/v1` and gets `/v1` appended again
(`/v1/v1/…`) is told to remove one. That hint only covers real routes: a path off the route
table gets the plain `404`, never a claim that `/v1` shims it. A `POST` to a static asset
(`/app.js`, `/style.css`, `/assets/…`, `/ext/…`), and a `GET` on a `/v1` path that only
serves `POST`, still answer `405`. A browser navigation (`Accept` leading with `text/html`)
reaches the dashboard even when it carries `Authorization`, so an auth proxy's Basic header
does not turn a page load into a JSON `404`.

## Health

| Path | Meaning |
| --- | --- |
| `GET /health` | process liveness and version |
| `GET /ready` | additionally reads the store; use for readiness |
| `GET /metrics` | Prometheus text behind the admin gate |
