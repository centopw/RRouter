# 0077 — Reasoning effort translation: absolute budgets, a high default, a clamped OpenAI wire

- **Status:** Accepted
- **Date:** 2026-12-10
- **Deciders:** maintainers

## Context

An Anthropic `/v1/messages` request carries reasoning intent as `thinking.budget_tokens`,
`thinking.type` and optionally `output_config.effort`. OpenAI-chat and Responses providers
only understand `reasoning_effort`. The translator derived that effort from the share
`budget_tokens / max_tokens`. Clients such as omp add the budget on top of `max_tokens`, so
the share understates the intent: budget 16384 with max_tokens 49152 became `low`, 8192 with
32768 became `low`, while 31999 with 32000 became `max`. A request with `thinking.type`
`adaptive` and no effort sent no `reasoning_effort` at all, so the provider default applied
(`low` for at least one provider). The usage row only read the inbound body, so none of this
was visible: the drawer showed no effort for these requests.

## Decision

1. **Effort comes from the absolute budget:** below 2048 tokens is `low`, below 12288 is
   `medium`, anything larger is `high`. `max_tokens` is no longer consulted. An explicit
   `output_config.effort` always wins.
2. **Thinking without a budget is `high`.** `thinking.type` `adaptive`, or `enabled` with no
   budget, and no explicit effort yields `high`, Anthropic's default effort, so a thinking
   request never silently falls to the provider default. `disabled` stays disabled.
3. **The OpenAI-chat and Responses wire is clamped to `low`, `medium`, `high`, `none`:**
   `minimal` becomes `low`, `xhigh` and `max` become `high`. The parsed `Reasoning.effort`
   keeps the uncapped value, so the Anthropic budget and Google thinking renderers are
   unchanged.
4. **The usage row records the effort actually sent.** When the inbound body names no effort,
   the first outbound body built for the request supplies it. An inbound effort is never
   overwritten.

## Consequences

- **Positive:** a 16K-budget request reaches the provider as `high`; thinking requests always
  carry an explicit effort; the drawer shows what the provider received.
- **Negative:** a conversion from another dialect that asked for `minimal` or `xhigh` now
  reaches the OpenAI wire as `low` or `high`. Same-dialect OpenAI requests are forwarded
  without translation and keep their exact value.
- **Superseded in part:** a model that publishes its supported efforts is sent the nearest
  supported level instead of the clamped one, see ADR 0078.
- **Neutral:** when a request fails over between providers the recorded effort is the first
  attempt's.

## Where in the code

- `crates/rrouter-translate/src/reasoning.rs` — `parse_anthropic`, `effort_for_budget`,
  `openai_effort`
- `crates/rrouter-translate/src/openai_chat.rs`, `responses.rs` — render `openai_effort`
- `crates/rrouter-gateway/src/proxy.rs` — `Attempt::body_for`,
  `RequestTrace::fill_reasoning_effort`
- `crates/rrouter-gateway/tests/proxy.rs` — `anthropic_thinking_budget_reaches_an_openai_chat_provider_as_effort`
