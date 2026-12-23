# 0097 — Curation is data: tested recipes, combo tiers, team allowlists

- **Status:** Accepted
- **Date:** 2026-12-11
- **Deciders:** maintainers
- **Slice:** R3.4 (MX-53, MX-24, MX-46)

## Context

Three curation surfaces existed only as marketing claims or per-object settings:

- The dashboard shipped nine coding-agent and SDK recipes, but nothing said which ones were
  verified. A wrong snippet is worse than a missing one: the user blames the gateway.
- "Tiered combos" (subscription → cheap → free) is a competitor feature. RRouter had combos,
  free mode and a subscription reserve, but no way to say what a chain is *expected* to spend.
- Model allowlists existed per API key. A team had budgets and connections but no way to say
  "this workspace may only use these models", so an operator had to repeat the list on every
  key in the team and could silently forget one.

## Decision

1. **`tested` means "asserted by the test suite", nothing more.** Each recipe carries a
   boolean; the quickstart page renders it as a badge. `ui/tests/recipes.test.ts` pins the
   exact tested set and asserts the emitted text (parsed JSON/YAML shapes, base URLs, model
   ids) for those recipes. A recipe without that test is `tested: false` and says
   "untested" in the UI. No recipe claims live verification against the vendor tool.
2. **A combo tier is a label, never an input.** `ComboTier` is `subscription | paid | free`,
   stored in `combos.tier` (NULL = unlabelled) and exposed by the combos API. The planner,
   dispatcher and `cheapest` strategy do not read it; ordering is still the chain order and
   the strategy. Tier editing reuses the existing create-or-replace `POST /api/combos`:
   absent keeps the current label, `null` clears it, an unknown string is a 400. This is the
   same write path as `strategy` and `router_model`, so no new endpoint exists.
3. **A team allowlist is an intersection, not a replacement.** `teams.allowed_models` holds
   a JSON array of refs (exact `provider/model`, `provider/*` globs, bare ids) or NULL for no
   team restriction. Admission checks the team list and the key list independently, so a
   request must satisfy both: effective set = team ∩ key. The matcher is
   `rrouter_router::model_allowed`, the same function the per-key list uses, so a bare id
   matches on any provider and `provider/*` covers the whole provider. A mismatch is
   `403 team_model_not_allowed` naming the team and the requested model, distinct from the
   key-level `403 model_not_allowed`. `Some([])` denies every model — an empty list is a
   restriction, not "unrestricted"; only NULL is unrestricted. Team rows are already cached
   per key and dropped by `invalidate_admission`, so an edit applies to the next request.

Schema: migration V54 (`SCHEMA_VERSION` 54) adds `combos.tier TEXT` and
`teams.allowed_models TEXT`, both nullable so an existing database upgrades with every
object unlabelled and unrestricted.

Structural note: `Combo` and `Team` are declared in `crates/rrouter-store/src/store.rs` and
re-exported by `crates/rrouter-store/src/lib.rs`, and the key→team row read lives in
`store.rs::key_team_row`; those three additive edits (a field, a SELECT column, a re-export)
belong to this change even though the module owners are `teams.rs` and `migrations.rs`.

## Consequences

- Curation is operator data: no hosted catalog, no remote list, no second source of truth.
- A tier cannot silently change routing; making it do so (e.g. `cheapest` preferring
  `subscription`) is a separate decision with its own tests.
- A team admin who wants "these models only" writes one list, and every key in the team —
  including keys created later — inherits it. Keys cannot widen a team restriction.
- Migration V54 is additive and idempotent on fresh databases; downgrading loses labels only.
