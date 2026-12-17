# 0105 — Model-scoped access cooldowns and explained cooldowns

- **Status:** Accepted
- **Date:** 2026-12-17
- **Deciders:** maintainers

## Context

On 2026-12-17 an upstream returned `403 {"error":{"code":"FORBIDDEN","message":
"Please subscribe to model in the API Key: ...","type":"permission_error"}}` for one model.
The key itself was valid; it was only not subscribed to that model. The retry classifier
mapped every 401/403 to `ErrorClass::Auth`, and the breaker opened the whole connection for
`OPEN_AUTH_ERROR` (300 s). Every model on that connection stopped routing for five minutes.
The following requests then got `429 all_candidates_cooling_down` with no cause in the
message, so the real 403 was invisible and users read it as provider rate limiting.

## Decision

1. `retry::classify` owns the distinction. `ErrorClass::ModelAccess` is selected for a
   401/403/404 whose upstream body or JSON `message` matches one of the model-access
   markers next to the context and policy marker lists (`subscribe to model`,
   `not subscribed`, `does not have access to model`, `no access to model`,
   `model is not available for your`, `not allowed to use model`, `model_not_found`,
   case-insensitive). `ClassRules.model_access` defaults to `Failover`, so other
   candidates for the same model are still tried. A plain 401/403 with no marker stays
   `ErrorClass::Auth` and keeps the existing whole-connection 300 s open.
2. `Breaker::record_error_for` is the single entry point for errors. It classifies once,
   derives the status and cause, and writes a `ModelAccess` failure only to that
   `(connection, model)` `ModelEntry` for `OPEN_AUTH_ERROR`; the connection breaker is not
   touched. `record_failure_for(status)` keeps its status-only behaviour for probe and
   ledger callers, and `record_failure_for_detail` lets the streaming verdict reuse a
   classification made by `StreamVerdict::fail_error`.
3. Connection entries and model cooldown entries remember the upstream status and a
   single-line cause built as `upstream <status> from <provider>: <message>` (JSON
   `message` field first, then the first non-empty body line) collapsed and capped at 200
   characters. No headers or credentials are copied. `block_reason` exposes the blocking
   cause alongside the wait; `attempt_order` picks the candidate that frees first and
   `blocked_plan` repeats its cause:
   `every candidate for model X is cooling down after <cause>; retry in Ns`.
4. When that soonest-freeing block is a 429, the exhausted-plan error remains
   `429 all_candidates_cooling_down` with `Retry-After`. For any other block (plain auth,
   model access, server error, overload, health bench) it is
   `503 all_candidates_unavailable` with `Retry-After`, backed by a new
   `Error::Unavailable` variant so OpenAI and Anthropic error bodies carry the
   `all_candidates_unavailable` code and the gateway writes the header. Unrouted usage rows
   classify that code as `no_healthy_candidate`.
5. `BreakerEvent::ConnOpen` and `BreakerEvent::ModelCooldown` carry `status` and `cause`
   with `#[serde(default)]`. The Redis breaker sync envelope serialises the event as JSON,
   unknown fields are ignored by older replicas and missing fields default on newer ones,
   so cause state travels across replicas without a format version bump.

## Consequences

A key that lacks access to one model no longer benches the other models on the same
connection, while failover for the requested model still works. Plain credential failures
keep the connection-wide 300 s breaker. Exhausted-plan errors now say which upstream, status
and message caused the cooldown, and answer 503 instead of 429 when the cause is not rate
limiting, so clients and operators can tell the two apart. Model-scoped access markers are
heuristic text matching on upstream errors; a provider that words a model-gated 403
without any marker still falls back to whole-connection auth behaviour, which is safe but
suboptimal.
