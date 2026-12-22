# 0111 — Dashboard imports point one way: app, pages, components, lib

- **Status:** Accepted
- **Date:** 2026-12-22
- **Deciders:** maintainers

## Context

`app`, `pages`, `components` and `lib` imported each other in a circle, and so did the
Providers and Usage pages. Shared rules such as "is this model free" and "what is this account
called" lived in one page's folder, so lower layers reached up to use them.

## Decision

1. **`app` → `pages` → `components` → `lib`.** A module imports from its own layer or below.
2. **A rule used by more than one page lives in `lib`**: prices, provider and connection labels,
   time left, and the free-mode document.
3. **The Providers page may read Usage; Usage does not read Providers.** Capacity belongs to
   Usage (ADR 0110) and Providers shows it.
4. **A context is declared by the layer that reads it.** `PageHeader` reads the section tabs, so
   `components/section-tabs.ts` declares them and `app` fills them in.
5. **Provider status rules take the current time as an argument**, so tests set the clock.

## Consequences

- `deslop-please` run in `ui/` reports no `module-cycle` and no `time-in-test`.
- It still reports wide directories and a wide `lib`; those need their own design, not more moves.

## Where in the code

- `ui/src/lib/price.ts`, `ui/src/lib/provider-labels.ts`, `ui/src/lib/connection-label.ts`,
  `ui/src/lib/free-mode-model.ts`, `ui/src/lib/format.ts` — `until`, `WINDOW_LABEL`
- `ui/src/app/command-palette.tsx`, `ui/src/components/section-tabs.ts`,
  `ui/src/pages/auth/admin-required.tsx`
