# 0101 — Context Mode cuts excerpts only

- **Status:** Accepted — the "stores no payload" part is superseded by
  [ADR 0108](0108-context-mode-recovery.md), which holds cut text in memory so the
  agent can fetch it back
- **Date:** 2026-12-16
- **Deciders:** maintainers

## Context

Context Mode reduces large tool results to the parts relevant to the tool
call that produced them, then appends a marker where the rest was cut. It
runs inside the gateway, beside RTK and Caveman, on the request body before
it is sent upstream.

## Decision

Context Mode only cuts text. It injects no search tool, calls no upstream
model, and stores no payload for later retrieval.

- **Counters only.** `compression_events` carries byte counts and the
  `context_before` / `context_after` columns, never payload text. The
  repository's privacy boundary for this table is that a row is a counter,
  not a copy of the request or its tool results.
- **No call interception.** A gateway cannot reliably intercept and answer
  tool calls inside a streamed response; the model chooses its calls as the
  stream is emitted, and injecting a search tool would require changing the
  tool catalog two ways for the same request.
- **Deterministic output.** The same input must produce the same body so
  upstream prompt caches stay valid across turns and replicas. A retrieval
  loop would make the rewrite depend on history the cache key does not see.

## Consequences

Cut text is only recoverable by re-running the original tool; the model sees
the marker and the retained excerpt, not an index of what was dropped. The
upgrade path, if recovery becomes a requirement, is a gateway-side retrieval
tool that serves the stored payload from a bounded cache rather than widening
the compression event row.
