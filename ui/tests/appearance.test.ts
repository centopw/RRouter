import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const css = readFileSync(new URL("../src/index.css", import.meta.url), "utf8");
const init = readFileSync(new URL("../public/theme-init.js", import.meta.url), "utf8");

function tokens(selector: string): Record<string, string> {
  const start = css.indexOf(`${selector} {`);
  assert.ok(start >= 0, `missing CSS rule for ${selector}`);
  const body = css.slice(start, css.indexOf("\n}", start));
  return Object.fromEntries([...body.matchAll(/--([a-z0-9-]+):\s*([^;]+);/g)].map(([, name, value]) => [name!, value!.trim()]));
}

const THEMES = { light: tokens('[data-theme="light"]'), dark: tokens('[data-theme="dark"]') };

function luminance(hex: string): number {
  const linear = [1, 3, 5]
    .map((offset) => parseInt(hex.slice(offset, offset + 2), 16) / 255)
    .map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * linear[0]! + 0.7152 * linear[1]! + 0.0722 * linear[2]!;
}

function ratio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi! + 0.05) / (lo! + 0.05);
}

test("light and dark define the same semantic and provider colours", () => {
  const themed = (theme: Record<string, string>) => Object.keys(theme).filter((name) => /^(sem|provider)-/.test(name)).sort();
  assert.deepEqual(themed(THEMES.light), themed(THEMES.dark));
  assert.notEqual(THEMES.light["sem-bg"], THEMES.dark["sem-bg"]);
});

test("text clears WCAG AA on every surface it is written on", () => {
  for (const [name, theme] of Object.entries(THEMES)) {
    for (const surface of ["bg", "surface", "surface-2"]) {
      for (const text of ["fg", "ink-soft", "muted", "faint", "accent-text", "pos", "warn", "neg", "info"]) {
        const value = ratio(theme[`sem-${text}`]!, theme[`sem-${surface}`]!);
        assert.ok(value >= 4.5, `${name}: ${text} on ${surface} is ${value.toFixed(2)}`);
      }
    }
    for (const tone of ["pos", "warn", "neg"]) {
      assert.ok(ratio(theme[`sem-${tone}-ink`]!, theme[`sem-${tone}-tint`]!) >= 4.5, `${name}: ${tone} tint`);
    }
    assert.ok(ratio(theme["sem-accent-ink"]!, theme["sem-accent"]!) >= 4.5, `${name}: accent button`);
    assert.ok(ratio(theme["sem-accent-ink"]!, theme["sem-accent-hover"]!) >= 4.5, `${name}: accent button hover`);
  }
});

test("dark ink stays readable on every pastel tile", () => {
  for (const tone of ["mint", "cyan", "amber", "coral", "blue", "violet"]) {
    assert.ok(ratio(THEMES.light["tile-ink"]!, THEMES.light[`tile-${tone}`]!) >= 7, tone);
  }
});

test("the brand mark keeps its motion", () => {
  for (const selector of [".pl-beam", ".pl-fringe-a", ".pl-fringe-b", ".pl-main-a", ".pl-main-b"]) {
    assert.ok(css.includes(`${selector} {`), selector);
  }
  for (const name of ["pl-scan", "pl-fa", "pl-fb", "pl-ma", "pl-mb"]) {
    assert.match(css, new RegExp(`@keyframes ${name}\\b`));
  }
});

function boot(stored: string | null, prefersDark: boolean): string | undefined {
  const dataset: Record<string, string> = {};
  vm.runInNewContext(init, {
    document: { documentElement: { dataset } },
    localStorage: { getItem: () => stored },
    matchMedia: () => ({ matches: prefersDark }),
  });
  return dataset.theme;
}

test("theme-init applies the stored theme and otherwise follows the system", () => {
  assert.equal(boot("dark", false), "dark");
  assert.equal(boot("light", true), "light");
  assert.equal(boot(null, true), "dark");
  assert.equal(boot("sepia", false), "light");
});
