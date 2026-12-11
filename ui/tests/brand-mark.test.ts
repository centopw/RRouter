import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { BrandMark } from "../src/components/brand-mark.tsx";

const markup = renderToStaticMarkup(createElement(BrandMark, { decorative: true, surface: "light" }));

function gradientStops(name: string): string[] {
  const gradient = markup.match(new RegExp(`<linearGradient id="[^"]*-${name}"[^>]*>([\\s\\S]*?)</linearGradient>`));
  assert.ok(gradient, `${name} gradient rendered`);
  return [...gradient[1]!.matchAll(/stop-color="([^"]+)"/g)].map((m) => m[1]!.toLowerCase());
}

function brandTokens(selector: string): Record<string, string> {
  const css = readFileSync(new URL("../src/index.css", import.meta.url), "utf8");
  const block = css.match(new RegExp(`\\${selector}\\s*\\{([\\s\\S]*?)\\n\\}`));
  assert.ok(block, `${selector} block present`);
  const tokens: Record<string, string> = {};
  for (const [, name, value] of block[1]!.matchAll(/(--comp-brand-r-(?:top|mid|bot)):\s*(#[0-9a-fA-F]{6})/g)) {
    tokens[name!] = value!;
  }
  return tokens;
}

function luminance(hex: string): number {
  const channels = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255) as [number, number, number];
  const [r, g, b] = channels.map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)) as [number, number, number];
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

test("arrow gradients use the measured brand stops", () => {
  assert.deepEqual(gradientStops("sTopGrad"), ["#092355", "#09c7f9"]);
  assert.deepEqual(gradientStops("sMidGrad"), ["#0b2c95", "#0094ff", "#04beff"]);
  assert.deepEqual(gradientStops("sBotGrad"), ["#310d93", "#702ffd"]);
});

test("the R is near-black on light surfaces and silver on dark surfaces", () => {
  for (const selector of ['[data-brand-surface="light"]', ':root']) {
    const tokens = brandTokens(selector);
    for (const name of ["--comp-brand-r-top", "--comp-brand-r-mid", "--comp-brand-r-bot"]) {
      assert.ok(tokens[name], `${selector} defines ${name}`);
      assert.ok(luminance(tokens[name]!) < 0.08, `${selector} ${name} ${tokens[name]} is dark`);
    }
  }
  const dark = brandTokens('[data-brand-surface="dark"]');
  for (const name of ["--comp-brand-r-top", "--comp-brand-r-mid", "--comp-brand-r-bot"]) {
    assert.ok(luminance(dark[name]!) > 0.4, `dark ${name} ${dark[name]} is silver`);
  }
  assert.match(markup, /stop-color="var\(--comp-brand-r-top\)"/);
  assert.match(markup, /stop-color="var\(--comp-brand-r-mid\)"/);
  assert.match(markup, /stop-color="var\(--comp-brand-r-bot\)"/);
});
