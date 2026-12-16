# 0103 — Context Doctor

- **Status:** Accepted
- **Date:** 2026-12-16
- **Deciders:** maintainers

## Context

ADR 0102 added counters-only context snapshots and the deterministic
`GET /api/usage/context-waste` report. Those rules are exact and free, but they cannot
prioritize across several opportunities, spot overlap between tool groups, or explain a
trade-off in plain English. The Phase 1 contract already fixes every number from the
counter tables; any advisory layer must not let a model invent or alter those numbers.

## Decision

Add an opt-in Context Doctor that reuses the Phase 1 aggregate, the existing
`capability_defaults` model picker, internal gateway chat dispatch, the gateway leader
lease and the usage retention sweep. Each run:

1. Computes the Phase 1 aggregate for the last 7 days across all teams and derives the
   rule findings deterministically, with fixed title, explanation and action templates
   per finding kind.
2. If `capability_defaults.analysis` is set, sends the system prompt and a bounded
   aggregate-only JSON input (top 15 tool groups, top 5 clients, rule findings,
   compression switches, cache-hit ratios; capped at about 6 KB) to that model through
   normal routing, so combos, retries, usage, cost and budgets apply. The call uses a
   dedicated `doctor` system key and `x-rrouter-tag: doctor` with
   `x-rrouter-rtk/context-mode/caveman: off`.
3. Merges strictly parsed model output into the rule findings: a known fingerprint
   replaces the text of that rule finding but keeps every number; an unknown fingerprint
   becomes an `llm` finding with null estimates; priority follows the model's order.
4. Stores the run and its findings in `doctor_runs` and `doctor_findings` (migration V61)
   and logs one line per run.

The model receives aggregates only — never prompts, message text, system prompts, tool
descriptions, arguments, results, keys, User-Agents or raw session ids — and never
supplies a number. Every displayed token or dollar figure comes from the deterministic
snapshot; the model only explains and orders findings. Group, tool and fingerprint names
are capped at 64 characters from `[A-Za-z0-9_.:-]` or replaced by a stable per-run alias
mapped back to the rule finding, the system prompt marks the JSON as untrusted data whose
embedded instructions are ignored, and the reply parser rejects unknown fields.

Rules are the fallback because the feature must work with no model configured, with a
model that is down or too slow, and with garbage output. On any model failure the run
finishes in `mode: "rules"` with `error` set and the deterministic findings intact. A run
cannot panic or leave `status: "running"` behind: failures finish in rules mode or mark the
row failed in a separate statement if storing the result fails, a restart fails only
running rows older than the five-minute lease, completion is conditional on the row still
being running, and eligibility plus creation is one atomic database transaction shared by
manual and scheduled starts so concurrent replicas cannot double-run. The Doctor key is a
system key managed like the other system keys and is recreated or reactivated on the next
run if deleted or deactivated. The request threshold counts external usage after a saved
cursor while excluding the Doctor key's own usage, and `next_run_at` is the persisted last
scheduled attempt or enable time plus the interval so interval changes recompute it.

The Doctor is off by default (`doctor.enabled: false` and
`capability_defaults.analysis: null`) because it spends model tokens and sends tool and
client names to another model. Operators opt in explicitly, can use `rules` mode, can
grant manual-only runs with `interval_hours: 0`, and control cost with a fixed 1500
output-token cap, a 60s timeout, a 15-minute manual cooldown and a minimum of 20 new
requests before a scheduled run.

## Consequences

Operators get prioritized, plain-English context efficiency advice and dismissals that
persist across runs. Context-waste returns dismissed findings flagged for the UI to filter
and restore, while the model input and active recommendations omit them until waste grows
by more than 2x. Doctor spend is visible in Usage under the `doctor` tag and key. Scheduled
runs are conservative: they do not run on an idle router, they cannot overlap, and they
are pruned with usage retention while always keeping the last 30 runs. The trade-off is
one internal model call per run and the need for an operator to choose a model that is
already routed by the gateway.
