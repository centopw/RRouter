# 0110 — One dashboard design: borderless tiles, in dark and light

- **Status:** Accepted
- **Date:** 2026-12-22
- **Deciders:** maintainers

## Context

The dashboard offered six palettes, three corner styles and two densities. No combination was
looked at as a whole, contrast had to hold in twelve themes, and pages mixed bordered cards,
uppercase labels, badges and shadows. The Usage page led with the worst single account, so a
gateway with thirty healthy accounts could still open with a warning.

## Decision

1. **One design, two themes.** `ui/src/index.css` holds one light and one dark set of the
   `--sem-*` roles. Palettes, corners and density are gone; a stored choice for them is ignored.
   Without a stored theme the dashboard follows the system.
2. **Tiles.** Content sits in filled tiles with a 22px radius and a 10px gap. Borders, shadows
   and dividers are not used to separate things: space and surface tone are. Text is 13, 15, 24,
   28 or 42px.
3. **At most one solid pastel tile per page**, the hero, which answers the page's question. The
   same pastels fill provider logo squares and the current sidebar item. Text on them is
   always `--tile-ink`.
4. **The shell is one sidebar tile**, a 72px icon rail when collapsed, and a tab bar on phones.
   There is no top bar: search is a sidebar button that opens the command palette, and page
   tabs sit beside the page title.
5. **Capacity is judged per provider** (`ui/src/pages/usage/capacity.ts`). A provider is low when
   every active account is at risk, and out when none can serve. One account running out while
   another can take over is not a warning. The Usage hero, Providers hero and sidebar badge
   share this rule. When limits are unknown the page says so instead of claiming room.
6. **Motion** is limited to tiles arriving, charts drawing in and the current item gliding. All of
   it stops under `prefers-reduced-motion`.

## Consequences

- Saved sidebar layouts survive: "Routing & Capabilities" is read as "Routing".
- Context efficiency and Context Doctor moved to `/usage/context`.
- A new page uses `TileGrid`, `Tile`, `HeroTile` and `StatTile` from
  `ui/src/components/molecules/Tile.tsx` and the charts in `ui/src/components/charts.tsx`.
- `ui/tests/appearance.test.ts` checks text contrast in both themes.
- Chart series colours are validated for colour-blind separation on both tile colours; changing
  one means validating the set again.

## Where in the code

- `ui/src/index.css` — theme tokens, tile and chart motion
- `ui/src/components/molecules/Tile.tsx`, `ui/src/components/charts.tsx`
- `ui/src/app/desktop-sidebar.tsx`, `ui/src/app/mobile-navigation.tsx`,
  `ui/src/components/molecules/PageHeader.tsx` — the shell
- `ui/src/pages/usage/capacity.ts`, `ui/src/pages/usage/use-capacity.ts` — capacity per provider
