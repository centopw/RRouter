# 0102 — Context analytics without body capture

- **Status:** Accepted
- **Date:** 2026-12-16
- **Deciders:** maintainers

## Context

Every agent request carries a large static prefix (system prompt, tool definitions and MCP
schemas) plus repeated conversation history. The request anatomy from ADR 0100 shows the
shape of one request, but it only exists when `capture_bodies` is on (default off) and is
served one request at a time. Operators need window-level waste reports — how many tokens
tool groups declare, which are never called, how many tool results are oversized — without
retaining request bodies.

## Decision

Context analytics are a separate, default-on switch, `context_analytics`, decoupled from
`capture_bodies`. The gateway computes the anatomy from the already-parsed inbound body on
chat, Responses and Anthropic Messages requests and stores compact counter tables
(`context_snapshots` and `context_tool_groups`, migration V60 on SQLite and Postgres) off
the response path. The tables hold names, counts, sizes and hashes only, and are pruned on
the usage retention cutoff in the same sweep as `compression_events`. `session_key` is
always a 16-hex SHA-256 hash scoped to the API key, never a raw session id or header value;
the SQLite-to-Postgres export includes both context tables.

The default is on for the same reason `usage` and `compression_events` are on: the rows
are counters at the same privacy level as those tables, never message text, tool
arguments, tool results, descriptions or raw User-Agent strings. MCP server and tool names
can still reveal internal tooling, so the data is readable only through the admin API with
the same team scoping as `/api/compression/stats`, and an administrator can turn the switch
off entirely.

There is no per-turn tool pruning or dynamic tool-definition trimming. Tools and the
system prompt sit at the front of the provider's prompt-cache prefix; mutating them per
turn invalidates the cached prefix on every turn and usually increases dollar cost, while
also breaking conversations that reference a tool the model can no longer call. Context
efficiency is reported as passive advice using cached-adjusted and uncached dollar
estimates; any future stripping must be static for a whole session and explicitly opted
in.

## Consequences

The waste endpoint answers unused-group, heavy-group, high-tool-share and oversized-result
questions with zero body-capture requirement, zero proxy mutation and no extra model spend.
Rows are counters: a snapshot cannot reconstruct a prompt, and pricing falls back to the
request's usage row when the model catalog has no price. Changing a client's MCP
configuration remains the operator's action; the gateway only reports the opportunity.
