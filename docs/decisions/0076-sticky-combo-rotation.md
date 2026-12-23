# 0076 — Sticky combo rotation: a conversation keeps its starting member

- **Status:** Accepted
- **Date:** 2026-12-10
- **Deciders:** maintainers

## Context

A `round_robin` combo used to pick its starting member from a durable per-combo counter that
advanced once per request. Consecutive turns of one conversation therefore started on
different members, and so reached different providers. Providers cache the prompt prefix per
account; a conversation that hops accounts every turn never hits that cache. With 115K-token
agent prompts the whole prefix was prefilled again on every turn, about five seconds before
the first output token.

Prompt-cache affinity already exists for the planner: `affinity_of` hashes the model, the
system prompt, the first message and `prompt_cache_key`, which is stable for every turn of a
conversation and differs between conversations.

## Decision

1. **A round-robin combo starts at `affinity_of(request) % member_count`.** The start is a
   pure function of the conversation, so every turn lands on the same member while that
   member is healthy.
2. **Fallback is unchanged.** The planner still rotates the member list from the start
   index, so a failing member falls through to the next ones in the same order every turn.
3. **Spread comes from the hash, not from a counter.** Distinct conversations hash to
   distinct starts, so load still spreads across members in aggregate. Within one
   conversation it no longer rotates.
4. **`fallback` and `smart` combos are untouched.** Fallback has no rotation; smart picks
   through its router model.
5. **The stored cursor is no longer read by routing.** `Store::next_combo_start` stays as a
   store API with its own tests; nothing in the request path calls it.

## Consequences

- **Positive:** upstream prefix caches stay warm across turns; time to first output drops
  for long conversations; no database write per request for round-robin combos.
- **Negative:** `round_robin` no longer distributes strictly request by request. A single
  very long conversation, or a few conversations that hash to the same member, load one
  member more than the others. Requests with an identical model, system prompt and first
  message share a member.
- **Neutral:** the combo's `cursor` column is now unused by routing.

## Where in the code

- `crates/rrouter-gateway/src/proxy.rs` — `combo_rotation`, `affinity_of`
- `crates/rrouter-router/src/planner.rs` — applies `combo_start` modulo the member count
- `crates/rrouter-gateway/tests/combo_affinity.rs` — same conversation, same member;
  distinct conversations spread; stable fallback order
