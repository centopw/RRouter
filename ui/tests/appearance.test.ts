import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { CORNERS, PALETTES } from "../src/lib/appearance.tsx";

const css = readFileSync(new URL("../src/index.css", import.meta.url), "utf8");
const init = readFileSync(new URL("../public/theme-init.js", import.meta.url), "utf8");

const IDS = ["alabaster", "nordic", "matcha", "tokyo", "rose", "amber"];

function declarations(selector: string): Record<string, string> {
  const pattern = selector
    .split(",")
    .map((part) => part.trim().replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
    .join(",\\s*");
  const match = new RegExp(`(?:^|\\n)${pattern}\\s*\\{([^}]*)\\}`, "s").exec(css);
  assert.ok(match, `missing CSS rule for ${selector}`);
  const out: Record<string, string> = {};
  for (const [, name, value] of match[1]!.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)) {
    out[name!] = value!.trim();
  }
  return out;
}

function luminance(hex: string): number {
  const clean = hex.replace("#", "");
  const channels = [0, 2, 4].map((offset) => parseInt(clean.slice(offset, offset + 2), 16) / 255);
  const linear = channels.map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * linear[0]! + 0.7152 * linear[1]! + 0.0722 * linear[2]!;
}

function ratio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi! + 0.05) / (lo! + 0.05);
}

const REQUIRED = [
  "bg",
  "sidebar",
  "surface",
  "surface-2",
  "surface-3",
  "row-hover",
  "selected",
  "rule",
  "line",
  "line-strong",
  "fg",
  "ink-soft",
  "muted",
  "faint",
  "accent",
  "accent-hover",
  "accent-text",
  "accent-ink",
  "info",
  "info-tint",
  "nav-accent",
  "focus-ring",
  "pos",
  "pos-tint",
  "warn",
  "warn-tint",
  "series-1",
  "series-2",
  "series-3",
];

test("every palette defines light and dark overrides for the full semantic token set", () => {
  for (const id of IDS) {
    const light = declarations(
      `[data-palette="${id}"][data-theme="light"], [data-palette="${id}"]:not([data-theme="dark"])`,
    );
    const dark = declarations(
      `[data-palette="${id}"][data-theme="dark"], [data-palette="${id}"].dark`,
    );
    for (const token of REQUIRED) {
      assert.ok(light[`sem-${token}`], `${id} light missing --sem-${token}`);
      assert.ok(dark[`sem-${token}`], `${id} dark missing --sem-${token}`);
    }
    assert.notEqual(light["sem-bg"], dark["sem-bg"], `${id} light and dark share a background`);
    assert.notEqual(light["sem-fg"], dark["sem-fg"], `${id} light and dark share a foreground`);
  }
});

test("palette CSS matches the exported PALETTES metadata exactly", () => {
  for (const palette of PALETTES) {
    const meta = { light: palette.light, dark: palette.dark };
    for (const mode of ["light", "dark"] as const) {
      const selector =
        mode === "light"
          ? `[data-palette="${palette.id}"][data-theme="light"], [data-palette="${palette.id}"]:not([data-theme="dark"])`
          : `[data-palette="${palette.id}"][data-theme="dark"], [data-palette="${palette.id}"].dark`;
      const decl = declarations(selector);
      assert.equal(decl["sem-bg"]!.toLowerCase(), meta[mode].bg.toLowerCase());
      assert.equal(decl["sem-surface"]!.toLowerCase(), meta[mode].surface.toLowerCase());
      assert.equal(decl["sem-sidebar"]!.toLowerCase(), meta[mode].sidebar.toLowerCase());
      assert.equal(decl["sem-surface-2"]!.toLowerCase(), meta[mode].elevated.toLowerCase());
      assert.equal(decl["sem-line"]!.toLowerCase(), meta[mode].line.toLowerCase());
      assert.equal(decl["sem-fg"]!.toLowerCase(), meta[mode].ink.toLowerCase());
      assert.equal(decl["sem-accent"]!.toLowerCase(), meta[mode].accent.toLowerCase());
      assert.equal(decl["sem-accent-text"]!.toLowerCase(), meta[mode].accentText.toLowerCase());
      assert.equal(decl["sem-accent-ink"]!.toLowerCase(), meta[mode].accentInk.toLowerCase());
    }
  }
});

test("alabaster keeps the original warm alabaster and charcoal defaults", () => {
  const light = declarations(
    `[data-palette="alabaster"][data-theme="light"], [data-palette="alabaster"]:not([data-theme="dark"])`,
  );
  const dark = declarations(
    `[data-palette="alabaster"][data-theme="dark"], [data-palette="alabaster"].dark`,
  );
  assert.equal(light["sem-bg"], "#f3f1ec");
  assert.equal(light["sem-surface"], "#faf9f5");
  assert.equal(light["sem-accent"], "#c2410c");
  assert.equal(dark["sem-bg"], "#141311");
  assert.equal(dark["sem-surface"], "#1c1a17");
  assert.equal(dark["sem-accent"], "#ea580c");
});

test("palette text tokens clear WCAG AA on their own backgrounds", () => {
  for (const palette of PALETTES) {
    for (const mode of ["light", "dark"] as const) {
      const p = palette[mode];
      const label = `${palette.id} ${mode}`;
      assert.ok(ratio(p.ink, p.surface) >= 7, `${label} ink/surface too low`);
      assert.ok(ratio(p.muted, p.surface) >= 4.5, `${label} muted/surface below AA`);
      assert.ok(ratio(p.accentText, p.surface) >= 4.5, `${label} accent-text/surface below AA`);
      assert.ok(ratio(p.accentText, p.bg) >= 4.5, `${label} accent-text/bg below AA`);
      assert.ok(ratio(p.accentInk, p.accent) >= 4.5, `${label} accent-ink/accent below AA`);
      assert.ok(ratio(p.accentInk, p.accentHover) >= 4.5, `${label} accent-ink/accent-hover below AA`);
      assert.ok(ratio(p.pos, p.surface) >= 4.5, `${label} pos/surface below AA`);
    }
  }
});

test("corner styles override the whole radius scale, not just the component tokens", () => {
  const expected = {
    crisp: {
      "radius-2xl": "8px",
      "radius-xl": "6px",
      "radius-lg": "4px",
      "radius-md": "4px",
      "radius-sm": "3px",
      "radius-surface": "8px",
      "radius-card": "6px",
      "radius-overlay": "8px",
      "radius-control": "4px",
      "radius-input": "6px",
      "radius-badge": "3px",
    },
    bento: {
      "radius-2xl": "16px",
      "radius-xl": "12px",
      "radius-lg": "8px",
      "radius-md": "6px",
      "radius-sm": "4px",
      "radius-surface": "16px",
      "radius-card": "12px",
      "radius-overlay": "16px",
      "radius-control": "8px",
      "radius-input": "12px",
      "radius-badge": "6px",
    },
    soft: {
      "radius-2xl": "22px",
      "radius-xl": "16px",
      "radius-lg": "12px",
      "radius-md": "10px",
      "radius-sm": "6px",
      "radius-surface": "22px",
      "radius-card": "16px",
      "radius-overlay": "22px",
      "radius-control": "12px",
      "radius-input": "16px",
      "radius-badge": "8px",
    },
  };
  for (const style of CORNERS) {
    const decl = declarations(`[data-corners="${style.id}"]`);
    for (const [token, value] of Object.entries(expected[style.id])) {
      assert.equal(decl[token], value, `${style.id} ${token}`);
    }
  }
});

test("compact density tightens the shell, sidebar, topbar, cards and tables", () => {
  assert.match(css, /\[data-density="compact"\] main#main-content\s*\{[^}]*padding:\s*1rem 1\.25rem/);
  assert.match(css, /\[data-density="compact"\] header\.sticky\s*\{[^}]*height:\s*3rem/);
  assert.match(css, /\[data-density="compact"\] header\.sticky input\s*\{[^}]*height:\s*2rem/);
  assert.match(css, /\[data-density="compact"\] aside > div:first-child\s*\{[^}]*height:\s*3rem/);
  assert.match(css, /\[data-density="compact"\] aside \.nav-scroll\s*\{/);
  assert.match(css, /\[data-density="compact"\] aside \.nav-scroll li > div\s*\{[^}]*padding-block:\s*0\.375rem/);
  assert.match(css, /\[data-density="compact"\] section\.rounded-2xl/);
  assert.match(css, /\[data-density="compact"\] table th,\s*\n\[data-density="compact"\] table td/);
  assert.match(css, /\[data-density="comfortable"\]\s*\{[^}]*--comp-page-gap/);
});

test("the accent bridge keeps --color-accent on the active palette", () => {
  const decl = declarations("[data-palette]");
  assert.equal(decl["color-accent"], "var(--sem-accent)");
  assert.equal(decl["color-accent-hover"], "var(--sem-accent-hover)");
  assert.equal(decl["color-accent-text"], "var(--sem-accent-text)");
  assert.equal(decl["color-accent-ink"], "var(--sem-accent-ink)");
});

test("the brand mark motion rules survive the palette additions", () => {
  for (const selector of [".pl-beam", ".pl-fringe-a", ".pl-fringe-b", ".pl-main-a", ".pl-main-b"]) {
    assert.match(css, new RegExp(`${selector.replace(".", "\\.")}\\s*\\{`));
  }
  for (const name of ["pl-scan", "pl-fa", "pl-fb", "pl-ma", "pl-mb"]) {
    assert.match(css, new RegExp(`@keyframes ${name}\\b`));
  }
});

test("theme-init restores theme, palette, density and corners before first paint", () => {
  assert.doesNotMatch(init, /\b(const|let)\b|=>|`/);
  assert.match(init, /document\.documentElement\.dataset\.theme/);
  assert.match(init, /document\.documentElement\.dataset\.palette/);
  assert.match(init, /document\.documentElement\.dataset\.density/);
  assert.match(init, /document\.documentElement\.dataset\.corners/);
});

function boot(store: Record<string, string>) {
  const dataset: Record<string, string> = {};
  const classes = new Set<string>();
  const sandbox = {
    document: {
      documentElement: {
        dataset,
        classList: {
          toggle(name: string, on: boolean) {
            if (on) classes.add(name);
            else classes.delete(name);
          },
        },
      },
    },
    localStorage: {
      getItem(key: string) {
        return Object.hasOwn(store, key) ? store[key]! : null;
      },
    },
  };
  vm.runInNewContext(init, sandbox);
  return { dataset, classes };
}

test("theme-init applies stored preferences to the document element", () => {
  const { dataset, classes } = boot({
    "rrouter:theme": "dark",
    "rrouter:palette": "tokyo",
    "rrouter:density": "compact",
    "rrouter:corners": "soft",
  });
  assert.equal(dataset.theme, "dark");
  assert.equal(dataset.palette, "tokyo");
  assert.equal(dataset.density, "compact");
  assert.equal(dataset.corners, "soft");
  assert.ok(classes.has("dark"));
});

test("theme-init falls back to the Bento defaults on empty or unknown storage", () => {
  const { dataset, classes } = boot({
    "rrouter:theme": "sepia",
    "rrouter:palette": "neon",
    "rrouter:density": "wide",
    "rrouter:corners": "round",
  });
  assert.equal(dataset.theme, "light");
  assert.equal(dataset.palette, "alabaster");
  assert.equal(dataset.density, "comfortable");
  assert.equal(dataset.corners, "bento");
  assert.equal(classes.has("dark"), false);
});
