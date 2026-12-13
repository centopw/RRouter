# 0100 — Per-request context anatomy

- **Status:** Accepted
- **Date:** 2026-12-13
- **Deciders:** maintainers

## Context

Request captures truncate the stored body at 64 KB (`CAPTURE_CAP` in
`crates/rrouter-gateway/src/proxy.rs`), while agent requests (Codex CLI, omp,
Claude Code) routinely exceed 400 KB because every MCP tool definition is
repeated in the body. The dashboard inspector therefore cannot derive a
context breakdown from the stored copy: the part that costs the most is
exactly the part that was cut.

## Decision

The gateway computes a per-request **context anatomy** at capture time, from
the full inbound JSON body, before truncation, and stores it beside the
capture in `request_captures.request_anatomy` (nullable TEXT, migration V58 on
SQLite and Postgres). `GET /api/usage/{request_id}/capture` returns it parsed
as `request_anatomy`, or `null` for rows written before V58 or while body
capture is off.

The pure function lives in `rrouter_translate::request_anatomy(dialect, &Value)`
(`crates/rrouter-translate/src/anatomy.rs`) and supports OpenAI Chat, OpenAI
Responses and Anthropic Messages; other dialects report the total only.

## Estimate method

Sizes are exact: `bytes` is the compact `serde_json` serialization length of
the item; `total.bytes` is the serialization length of the whole body, which
equals the wire body for compact JSON. Tokens are `chars / 4`, matching the
core of `rrouter_translate::cache::estimate_tokens`; per-section tokens apply
the same divisor to the characters that section contributes. Non-ASCII text
counts characters, not bytes, so token estimates stay comparable to the
existing cache heuristic.

Sections are **views**, not a partition: `tool_calls` and `tool_results` are
subsets of the message payload, and `tools.groups` partitions the tools
section. Only `total` describes the body as a whole. `count` is the number of
items folded into that section (messages, blocks, tools, or calls), so the UI
can show "3 tool groups, 47 tools" without re-parsing.

Grouping rules:

- Tool names of the form `mcp__<server>__<tool>` collapse to the server name.
- Codex `namespace` tools, including those inside Responses `additional_tools`
  input items, group under the namespace name; namespace wrappers are not
  counted as tools themselves.
- Everything else groups as `builtin`.
- Tool results group by the tool name recorded on the matching call when it
  was seen in the same body (Chat `tool_call_id`, Responses `call_id`,
  Anthropic `tool_use_id`); MCP results collapse to the server like tools.
- Each tool group lists its five heaviest tools by name.

## Why server-side

The client sees only the truncated capture. Computing in the gateway is the
only place the full body exists, it costs one parse per captured request, and
it keeps the definition single-sourced for every client of the API. The
capture switch governs it: no body capture, no anatomy.

## Privacy

The anatomy contains names, counts and sizes only — never message text, tool
descriptions, arguments, results, or image data. It is derived from an
already-captured body and inherits its retention.
