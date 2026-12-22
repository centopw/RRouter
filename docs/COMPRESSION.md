# Compression

Three methods trim a request, each with its own switch, all stored under one settings key
and edited on **ROUTING → Compression** (`/compression`, admin only). Every change saves
immediately; a failed save keeps the previous value.

| Method | Side | Effect |
| --- | --- | --- |
| `rtk` (Token Saver) | input · tool results | compresses noisy tool results before they reach the provider |
| `context_mode` (Context Mode) | input · large tool results | cuts oversized tool results down to the most relevant excerpts |
| `caveman` | output · model replies | appends a terse-output style instruction to the system prompt |

## Settings

```json
{
  "compression": {
    "rtk": true,
    "caveman": false,
    "caveman_level": "full",
    "context_mode": false,
    "context_mode_level": "balanced"
  }
}
```

- `rtk` — boolean, default `true`. Compresses tool results on the inbound body: grouped
  greps, diffs and build logs collapse to their structure, long dumps keep head and tail
  with a marker. Error results are never touched.
- `caveman` — boolean, default `false`. Off because the instruction changes how *every*
  model reply reads.
- `caveman_level` — `lite`, `full` or `ultra`, default `full`. An unknown name is refused
  with `400`, never defaulted.
- `context_mode` — boolean, default `false`. Cuts oversized tool results to relevant
  excerpts after RTK runs.
- `context_mode_level` — `gentle`, `balanced` or `aggressive`, default `balanced`. An
  unknown name is refused with `400`, never defaulted.

`PUT /api/settings` with `{"compression": {...}}` deep-merges: a patch naming one sub-key
keeps the others, and an unknown sub-key is ignored. A non-boolean
`rtk`/`caveman`/`context_mode` or an unknown level answers `400`. The write is audited as
`settings_updated` with the top-level key name only.

The flat pre-`compression` key `rtk` is still read — as the `rtk` default — only while no
`compression` object is stored. It is never written, and the stored copy is left untouched
so a rollback still honours it.

The stored block is mirrored into process atomics on startup and after every settings
write, so the proxy reads no database row per request.

## Per-request headers

| Header | Values | Absent |
| --- | --- | --- |
| `x-rrouter-rtk` | `off`, `0`, `false` disable (case-insensitive); any other value enables | stored `compression.rtk` |
| `x-rrouter-context-mode` | same | stored `compression.context_mode` |
| `x-rrouter-caveman` | same | stored `compression.caveman` |

The header is the whole decision: `x-rrouter-rtk: on` enables RTK even when the stored
switch is off, and `x-rrouter-context-mode` / `x-rrouter-caveman` behave the same way.

## Pipeline order

On `/v1/chat/completions`, `/v1/responses` and `/v1/messages`:

```mermaid
flowchart LR
  guard["guardrails<br/>(refuse)"] --> redact["PII redaction<br/>(opt-in per key)"] --> admit["admission<br/>(key · quota · allowlist)"]
  admit --> rtk["RTK<br/>(input)"] --> ctx["Context Mode<br/>(input excerpts)"] --> cave["Caveman<br/>(input style)"] --> plan["plan → dispatch"]
```

Ordering is deliberate:

- Guardrails and admission run first, so a refused prompt costs no compression work.
- RTK runs on the wire body before planning, so same-dialect forwarding sends the
  compressed body unchanged.
- Context Mode runs right after RTK on the remaining large tool results, sharing the same
  session-pinned prefix watermark so mid-session toggles or level changes never rewrite
  earlier cached turns.
- Caveman appends its instruction afterwards, to the prompt that will actually be sent, and
  the canonical parse is refreshed from the rewritten body. Routing reads the same body.

## Caveman

The instruction targets the response style only: code, paths, commands, error text, URLs
and identifiers stay verbatim, and security warnings, irreversible-action confirmations and
ordered multi-step sequences stay in normal prose. Each level is one fixed sentence, aimed
at the dialect's system slot:

| Dialect | Where the instruction goes |
| --- | --- |
| OpenAI Chat Completions | joined to the first system message, or a new system message opened at index 0; user and assistant turns untouched |
| OpenAI Responses | joined to `instructions`, created when absent or `null` |
| Anthropic Messages | joined to `system`, as a string or an appended text block |
| Embeddings, Code Assist, Qoder | never touched |

A string slot gets the instruction appended after a blank line; an existing instruction
in the body always stays first. Injection is idempotent: the shared marker line
(`Keep code, paths, commands, error text, URLs and identifiers verbatim.`) is searched for
anywhere in the body's system slot, so a second copy is never added — even after the level
changes. It is fail-open: a body whose system slot has an unexpected shape is forwarded
as written, never failed.

`rrouter_caveman_injected_total` counts requests whose body gained the instruction.
`rrouter_rtk_requests_total` and `rrouter_rtk_saved_bytes_total` count RTK the same way.
`rrouter_context_mode_requests_total` and `rrouter_context_mode_saved_bytes_total` count
Context Mode cuts separately, incrementing only when Context Mode actually cut a tool
result. Those counters are process-lifetime totals; the stored effect readout below is
what survives a restart.

## RTK

RTK rewrites only tool results: OpenAI `role: "tool"` content, Responses
`function_call_output` items and Anthropic `tool_result` blocks. Error results and blobs
below 500 bytes are skipped, and a filter that would grow the text or return nothing falls
back to the original string. Filters are shape-based, not per-provider, so a provider whose
dialect is one of the three chat families is covered; embeddings, Google Code Assist and
Qoder frames are never rewritten. Model replies are not compressed: output trimming is
Caveman's job.

### Cross-turn deduplication (`cross-turn-dedup`)

Multi-turn agents often re-send identical tool outputs on later turns (for example, re-reading
an unchanged file or diff). RTK scans non-error tool outputs above 500 bytes in chronological
order using collision-resistant SHA-256 digests:

- The earliest occurrence is kept intact (or compressed by its normal single-turn filter) so
  earlier prompt prefixes remain stable.
- Later identical occurrences are replaced with a compact deterministic back-reference marker
  naming the earlier tool call ID and original byte size
  (`[rtk: identical to earlier tool result <id> (<bytes> bytes)]`).
- Cross-turn deduplication hits are reported under the `cross-turn-dedup` filter label and
  their saved bytes are counted in `compression_events` and `rrouter_rtk_saved_bytes_total`.

### `cache_control` preservation

When a `tool_result` block, tool item, or inner text part carries an explicit non-null
`cache_control` marker (such as Anthropic prompt caching breakpoints), RTK never mutates that
block. Its payload hash is still indexed read-only so later unmarked duplicate tool outputs
can reference it without altering the pinned block.

### Session-pinned prefix watermark

Changing `compression.rtk` or flipping `x-rrouter-rtk` mid-session would normally rewrite
earlier turns and invalidate upstream prompt caches. To keep cached prefixes intact, the
gateway maintains an in-memory, bounded, TTL-evicted session watermark table keyed by session
affinity:

- Each entry stores only message counts, a SHA-256 prefix digest, per-range policy booleans,
  and a timestamp — never raw tool payload text, matching the counter-only privacy rule.
- On continuation turns whose prefix digest matches the stored watermark, messages before the
  watermark remain frozen under their original RTK policy while newly appended turns follow
  the updated setting. When a session switches from RTK off to RTK on, frozen prefix messages
  stay byte-identical and their tool output hashes are indexed read-only for deduplicating
  later turns.
- When a client truncates or edits earlier history so the prefix digest no longer matches the
  stored watermark, the gateway resets that session's watermark and applies the current policy
  cleanly.
- Watermark state is in-memory per gateway process (not persisted across restarts or
  replicated across replicas).

## Context Mode

Context Mode trims large tool results down to the excerpts most relevant to the tool call
that produced them. It runs after RTK on OpenAI `role: "tool"` messages, Responses
`function_call_output` items and Anthropic `tool_result` blocks, and leaves embeddings,
Google Code Assist and Qoder frames untouched.

| Level | Trigger (cut when over) | Budget (keep up to) |
| --- | --- | --- |
| `gentle` | 16 KB (16,384 bytes) | 8 KB (8,192 bytes) |
| `balanced` (default) | 8 KB (8,192 bytes) | 4 KB (4,096 bytes) |
| `aggressive` | 4 KB (4,096 bytes) | 1 KB (1,024 bytes) |

When a tool result exceeds the trigger, Context Mode splits it on line boundaries into
~512-byte chunks and fills the budget in this order:

1. Keep the first chunk (head) and last chunk (tail) so the start and finish are always
   visible.
2. Score the remaining chunks with BM25 against words taken from the originating tool
   call's name and arguments plus built-in diagnostic error words (`error`, `fail`,
   `failed`, `failure`, `panic`, `exception`, `traceback`, `warning`, `fatal`, etc.),
   keeping the highest-scoring chunks that fit in the budget. If no chunk matches any
   term, it alternates inward from the head and tail instead.

Gaps between kept chunks are marked in place, and a footer tells the model how much was
kept and where the full text is:

```text
[... N lines omitted ...]
```

```text
[context-mode: kept K of T bytes, the parts most relevant to "<preview>". Full text for about an hour: GET /v1/context/<id>?q=<words> or ?offset=<line> on this API with the same key. Otherwise re-run the tool with a narrower filter or range.]
```

`<id>` is the first 32 lowercase hex characters of the SHA-256 of the exact text that
was cut, so the same input always produces the same marker and the rewritten body stays
deterministic. A cut whose marker would not leave the result smaller is not made.

Context Mode never cuts:

- Error results (`is_error: true`).
- Ranged reads whose originating tool call carries an `offset`, `limit` or `view_range`
  argument.
- Blocks, items or messages pinned with a non-null `cache_control` breakpoint.
- Results at or under the level's trigger size (or where adding the markers would not
  shrink the text).

Context Mode excerpts are deterministic, so upstream prompt caches stay valid. The text it
cut is held in memory for about an hour and served back through the retrieval endpoint
below; nothing is written to disk, the database, Redis, logs, metrics labels or captures
([ADR 0108](decisions/0108-context-mode-recovery.md)).

## Retrieval endpoint

`GET /v1/context/{id}` returns the full text of one cut result, authenticated exactly like
the rest of `/v1` with the key that made the cut. An ID that is not 32 lowercase hex
characters is a `400`; an unknown, expired or other key's ID is a `404` whose message says
to re-run the tool. The endpoint takes no request budget, calls no provider and writes no
usage row. Responses are `text/plain; charset=utf-8` with `Cache-Control: no-store`, and
at most 3500 bytes — under the smallest Context Mode trigger (4096, `aggressive`), so a
recovered page that comes back as a tool result is never cut again.

```sh
curl -s -H "Authorization: Bearer $RROUTER_API_KEY" \
  "https://rrouter.example.com/v1/context/<id>?offset=1"
```

| Query | Effect |
| --- | --- |
| `?offset=N` (or `?offset=N&col=M`) | whole lines from 1-based line `N`; `col` is a byte position inside that line, for a line longer than a page |
| `?q=words` | the chunks that best match `words` (BM25, the same scoring Context Mode uses), each preceded by its line range, in document order; no match answers `200` with a note suggesting `offset`. Capped at 256 characters |

When more lines remain, the page's last line is `[lines A-B of L; next: offset=C]`, or
`[lines A-B of L; next: offset=C&col=D]` when a single line had to be split. Following the
hints from `offset=1` reproduces the text exactly; a page that was split inside a line
ends with one newline before the hint, which is the page's framing rather than text.
`q` wins when both `q` and `offset` are given.

Held text lives in the process that cut it, in memory only:

| Limit | Value |
| --- | --- |
| total | 64 MiB |
| per API key | 16 MiB |
| per text | 2 MiB (a larger text is not held) |
| lifetime | 60 minutes, refreshed when the same text is sent again |

A key at its limit evicts only its own oldest entries; the total limit evicts expired
entries first, then the oldest entry across keys. There is no background sweep: limits are
applied when a text is held. A restart loses the entries and replicas do not share them,
so the agent gets a `404` and re-runs the tool. Installations that run without required
keys share one anonymous scope.

## Effectiveness

Every request whose body actually changed writes one row to `compression_events`, so a
row's presence is the signal — nothing is stored for a request compression left alone.
The write happens after RTK, Context Mode and Caveman and runs off the response path: a
failed insert logs a warning and never fails the request.

| Column | Meaning |
| --- | --- |
| `ts` | unix seconds |
| `request_id` | the request id, the same one `x-request-id` reports |
| `key_id` | the gateway key that spent the request |
| `team_id` | resolved from `key_id` at insert, exactly as on the usage row |
| `rtk_before`, `rtk_after` | tool-result text bytes the token saver saw and produced (`0` when RTK had no hits) |
| `context_before`, `context_after` | tool-result text bytes Context Mode saw and produced (`0` when Context Mode had no hits) |
| `caveman` | `1` when the style instruction was appended |

The row is a counter, never a payload. A body that RTK, Context Mode or Caveman rewrote
records only the part that method touched: a Caveman-only request has `rtk_before`,
`rtk_after`, `context_before` and `context_after` at `0`; an RTK-only request leaves
`context_before` and `context_after` at `0`; a Context Mode-only request leaves
`rtk_before` and `rtk_after` at `0`. Turning all three methods off for a request with
`x-rrouter-rtk: off`, `x-rrouter-context-mode: off` and `x-rrouter-caveman: off` leaves
nothing to report, so nothing is recorded for it.

### Counter scope

`rtk_before` and `rtk_after` are the bytes of tool-result text only — the strings RTK was
handed and the strings it returned — never the whole request body. Blobs below 500 bytes
and text no filter recognized are counted on both sides when RTK hits elsewhere in the
same request, so they add to neither saving; if RTK had no hits on the request, both
columns are written as `0`.

`context_before` and `context_after` measure the tool-result text bytes Context Mode saw
(after RTK) and returned, and are likewise written as `0` when Context Mode made no cuts
on the request.

### Reading it

```sh
curl -s "http://127.0.0.1:20128/api/compression/stats?hours=168" -H "x-admin-token: <admin token>"
```

```json
{
  "hours": 168,
  "requests": 1204,
  "rtk_requests": 1103,
  "rtk_before": 18400000,
  "rtk_after": 5100000,
  "rtk_saved": 13300000,
  "rtk_saved_tokens_estimate": 3325000,
  "caveman_requests": 640,
  "context_requests": 215,
  "context_before": 4200000,
  "context_after": 1100000,
  "context_saved": 3100000,
  "context_saved_tokens_estimate": 775000
}
```

| Parameter | Default | Notes |
| --- | --- | --- |
| `hours` | `168` | clamped to `1`–`8760`; a non-numeric value answers `400` |
| `team_id` | none | a uuid; a reader may only name a team they belong to, otherwise `403` |

`requests` counts every row — RTK removed something, Context Mode cut something, Caveman
injected, or any combination. `rtk_requests` counts only rows with `rtk_before > 0`,
`context_requests` only rows with `context_before > 0`, and `caveman_requests` only rows
where the instruction went in, so the three do not sum to `requests`. `rtk_saved` is
`rtk_before - rtk_after` and `context_saved` is `context_before - context_after`, both
saturating at zero.

`rtk_saved_tokens_estimate` (`rtk_saved / 4`) and `context_saved_tokens_estimate`
(`context_saved / 4`) are estimates, not tokenizer runs: no provider's tokenizer is
authoritative for bytes that were never sent, so the rule of thumb stands in. Caveman's
saving is on the reply side and is not measured — its number is a count of injections.

Team scoping is the one `/api/usage/summary` uses: an admin sees every team and may narrow
to one, a reader sees their own teams.

### Retention

Nothing to configure: the rows follow the usage retention cutoff and are deleted with the
usage rows when `usage_retention_days` is above `0`. A prune failure is logged and reported
as zero without stopping the rest of the sweep. With retention off the rows are kept.

### Where it shows

**ROUTING → Compression** carries an Effect card over 24h, 7d or 30d: tool-result bytes
before and after, the percentage removed, the estimated tokens saved, changed requests and
Caveman injections. **Activity** adds one line — tokens saved across N requests — only when
the window holds at least one event, and links back to the Compression page.
