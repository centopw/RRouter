# 0108 — Context Mode holds cut text in memory for recovery

- **Status:** Accepted
- **Date:** 2026-12-22
- **Deciders:** maintainers
- **Supersedes:** the "stores no payload" part of [ADR 0101](0101-context-mode-excerpt-only.md)

## Context

Context Mode replaces an oversized tool result with the excerpts relevant to the
call that produced it and a marker where the rest was cut
([ADR 0101](0101-context-mode-excerpt-only.md)). The agent could only recover the
dropped text by re-running the tool, which is often expensive or not possible at all
(the output came from a one-shot command). The marker now names a content ID, and the
agent fetches the full text from the gateway with the same API key.

## Decision

The gateway keeps every text it cut in a bounded in-memory store and serves it back
through `GET /v1/context/{id}`.

- **Memory only.** No disk, database, Redis, log line, metric label or capture holds
  the text. A restart loses the entries; the agent then gets a 404 and re-runs the
  tool. The store lives in the process that cut the text, so replicas do not share
  it — an agent routed to another replica gets the same 404 and the same advice.
- **Keyed by API key.** An entry is readable only by the key that produced it, and
  the lookup answers 404 exactly as an unknown ID does, so the endpoint reveals
  nothing about texts it will not return. Installations that run without required
  keys share one anonymous scope.
- **Content-addressed.** The ID is the first 32 lowercase hex characters of the
  SHA-256 of the text that was cut. The same input therefore always produces the same
  marker, which keeps the rewritten body deterministic and upstream prompt caches
  valid; nothing about a host, a clock, a counter or store state enters the marker. A
  repeated text under the same key refreshes its expiry instead of duplicating.
- **No call interception.** The gateway still does not answer tool calls itself
  (ADR 0101): the retrieval is an ordinary HTTP GET the agent makes, so the tool
  catalog, the stream and the model's choices are unchanged.
- **Bounded.** 64 MiB in total, 16 MiB per API key, 2 MiB per text (a larger text is
  not held at all), 60 minutes per entry. A key at its limit evicts only its own
  oldest entries; the total limit evicts expired entries first, then the oldest entry
  across keys. There is no background task — the limits are applied when a text is
  held.
- **Bounded pages.** A response is at most 3500 bytes, below the smallest Context Mode
  trigger (4096), so a recovered page that comes back as a tool result is not cut
  again.

## Consequences

The text of a cut result survives for about an hour and only on the process that cut
it; it is lost on restart and absent from other replicas. Recovery costs one request
that bypasses no accounting: the endpoint takes no request budget, calls no provider
and writes no usage row. The marker grew by roughly 160 bytes, which is why a cut is
still rejected when the marker would not leave the result smaller.

`compression_events` remains a table of counters; nothing in this decision widens it.
