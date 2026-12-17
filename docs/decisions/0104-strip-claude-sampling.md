# 0104 — Strip sampling controls for newer Claude models

- **Status:** Accepted
- **Date:** 2026-12-17
- **Deciders:** maintainers

## Context

Anthropic removed `temperature`, `top_p` and `top_k` from current Claude models:
Claude Fable 5/5.1/5.2, Mythos 5/5.1/5.2, Opus 4.7/4.8/5/5.5 and Sonnet 5 reject
any value with a 400 (`temperature` is deprecated for this model), and Sonnet 5.5
and Haiku 5.5 reject non-default values. Older models (Opus and Sonnet 4.6 and
below, Haiku 4.5 and below, Claude 3.x) still accept the fields under the API
version RRouter sends (`anthropic-version: 2023-06-01`); the 2026-10-21 version
rejects sampling on every model.

RRouter forwarded `temperature` and `top_p` on every Anthropic request unless
thinking/effort was enabled, so the dashboard Playground defaults
(`temperature: 1.0`, `top_p: 1.0`) broke current Claude models. The decision must
be keyed on the resolved upstream model id, because clients address the provider
through aliases and providers may add prefixes (`anthropic.`, `us.anthropic.`) or
suffixes (`@date`, `-v1:0`).

## Decision

Claude models default to stripped sampling. `temperature`, `top_p` and `top_k`
are removed unless the resolved model is on a known-older allowlist: Opus or
Sonnet 4.6 and older, Haiku 4.5 and older, or Claude 3.x. Fable, Mythos and
unknown or future Claude families are stripped. Non-Claude models are untouched.

The rule lives once in `rrouter_translate::anthropic::claude_sampling_removed`
and is applied on every outbound path:

- `rrouter_translate::anthropic::build_request` omits and removes the fields for
  translated requests.
- The gateway's `drop_unsupported_sampling` calls the same predicate for
  same-dialect passthrough and special endpoints such as `count_tokens`, keeping
  the existing codex and thinking/effort stripping.

The predicate normalizes separators and ignores date suffixes and build numbers
when extracting the family and major/minor version, so it tolerates provider
prefixes and suffixes without trusting the client-facing alias.

## Consequences

Current and future Claude models accept RRouter requests regardless of the
Playground defaults, and older Claude models keep honouring explicit sampling
settings. If RRouter moves to `anthropic-version: 2026-10-21` or later, the
allowlist must be dropped so sampling is stripped for every Claude model.
