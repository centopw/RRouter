import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { BrandLogo, BrandMark } from "../src/components/brand-mark.tsx";

const mark = renderToStaticMarkup(createElement(BrandMark, { decorative: true, surface: "light" }));
const logo = renderToStaticMarkup(createElement(BrandLogo, { decorative: true }));
const css = readFileSync(new URL("../src/index.css", import.meta.url), "utf8");

const SLASH_A = "M 46.84 20.92";
const SLASH_B = "M 69.73 48.06";
const WORD_R = "M308.056640625 174.0H322.3974609375";
const WORD_T = "M602.90734375 113.951171875H591.30578125";
const WORD_LAST = "M677.1457421875 174.0H691.1105859375";

function ruleBody(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`${escaped}\\s*\\{([^}]*)\\}`, "s").exec(css);
  assert.ok(match, `missing CSS rule ${selector}`);
  return match[1]!;
}

function filledPaths(markup: string): string[] {
  return [...markup.matchAll(/<path\b[^>]*>/g)]
    .map((m) => m[0])
    .filter((tag) => /\sfill="/.test(tag))
    .map((tag) => /\sd="([^"]*)"/.exec(tag)![1]!);
}

function keyframes(name: string): string {
  const match = new RegExp(`@keyframes ${name}\\s*\\{([\\s\\S]*?)\\n\\}`, "s").exec(css);
  assert.ok(match, `missing @keyframes ${name}`);
  return match[1]!;
}

test("BrandMark renders the exact dual-slash geometry inside a clipped 86x92 frame", () => {
  assert.match(mark, /viewBox="10 4 86 92"/);
  assert.match(mark, /overflow="hidden"/);
  const ds = filledPaths(mark);
  assert.equal(ds.length, 4);
  assert.ok(ds[0]!.startsWith(SLASH_A));
  assert.ok(ds[1]!.startsWith(SLASH_B));
  assert.equal(ds[2], ds[0]);
  assert.equal(ds[3], ds[1]);
  assert.ok(ds.every((d) => d.endsWith("Z")));
  assert.match(mark, /data-state="idle"/);
  assert.match(mark, /data-brand-surface="light"/);
  assert.doesNotMatch(mark, /<style/);
  assert.doesNotMatch(mark, /linearGradient|stop-color/);
});

test("the mark layers #6366F1 fringes behind currentColor ink with the scanning beam on top", () => {
  const order = ["pl-fringe-a", "pl-fringe-b", "pl-main-a", "pl-main-b", "pl-beam"];
  const positions = order.map((name) => mark.indexOf(name));
  assert.ok(positions.every((position) => position >= 0));
  assert.deepEqual([...positions].sort((a, b) => a - b), positions);

  assert.equal((mark.match(/fill="#6366F1"/g) ?? []).length, 2);
  assert.equal((mark.match(/fill="currentColor"/g) ?? []).length, 2);
  assert.match(mark, /<line[^>]*stroke="#6366F1" stroke-width="2\.4" stroke-linecap="round"/);
  assert.match(mark, /<line[^>]*stroke="#ffffff" stroke-width="0\.9" stroke-linecap="round"/);
  assert.match(mark, /<line[^>]*x1="60" y1="6" x2="14" y2="94"/);
  const clip = /<clipPath id="([^"]+)"><path d="([^"]*)"><\/path><path d="([^"]*)"><\/path><\/clipPath>/.exec(mark);
  assert.ok(clip);
  assert.ok(clip[2]!.startsWith(SLASH_A));
  assert.ok(clip[3]!.startsWith(SLASH_B));
  assert.match(mark, new RegExp(`<g clip-path="url\\(#${clip[1]}\\)"><g class="pl-beam">`));
});

test("BrandLogo frames the animated mark beside the 340x100 geometric wordmark", () => {
  assert.match(logo, /viewBox="0 0 340 100"/);
  assert.match(logo, /<svg x="10" y="4" width="86" height="92" viewBox="10 4 86 92" overflow="hidden">/);
  const slashes = filledPaths(logo);
  assert.equal(slashes.length, 4);
  assert.ok(slashes[0]!.startsWith(SLASH_A));
  assert.ok(slashes[1]!.startsWith(SLASH_B));
  assert.equal(slashes[2], slashes[0]);
  assert.equal(slashes[3], slashes[1]);
  const wordmark = logo.slice(logo.indexOf('transform="translate(-23.95 -9.02) scale(0.4738)"'));
  assert.ok(wordmark.includes(WORD_R));
  assert.ok(wordmark.includes(WORD_T));
  assert.ok(wordmark.includes(WORD_LAST));
  assert.equal((wordmark.match(/<path /g) ?? []).length, 7);
  assert.match(logo, /<g clip-path="url\(#brand-beam-[^)]+\)"><g class="pl-beam">/);
  assert.match(logo, /<g fill="currentColor" transform="translate\(-23\.95 -9\.02\) scale\(0\.4738\)">/);
  assert.equal((logo.match(/fill="currentColor"/g) ?? []).length, 3);
  assert.doesNotMatch(logo, /<style/);
  assert.doesNotMatch(logo, /linearGradient|stop-color/);
});

test("the 2.5s scan, fringe and slash animations live in index.css with their exact offsets", () => {
  assert.match(ruleBody(".pl-beam"), /animation:\s*pl-scan 2\.5s cubic-bezier\(0\.45, 0, 0\.55, 1\) infinite/);
  for (const [selector, name] of [
    [".pl-fringe-a", "pl-fa"],
    [".pl-fringe-b", "pl-fb"],
    [".pl-main-a", "pl-ma"],
    [".pl-main-b", "pl-mb"],
  ] as const) {
    assert.match(ruleBody(selector), new RegExp(`animation:\\s*${name} 2\\.5s cubic-bezier\\(0\\.34, 1\\.56, 0\\.64, 1\\) infinite`));
  }

  const scan = keyframes("pl-scan");
  assert.match(scan, /0%,\s*6%\s*\{\s*transform: translateX\(-62px\);\s*opacity: 0;/);
  assert.match(scan, /14%\s*\{\s*opacity: 1;/);
  assert.match(scan, /44%\s*\{\s*transform: translateX\(76px\);\s*opacity: 1;/);
  assert.match(scan, /52%,\s*100%\s*\{\s*transform: translateX\(90px\);\s*opacity: 0;/);

  assert.match(keyframes("pl-fa"), /28%\s*\{\s*transform: translate\(-6px, 0\);\s*opacity: 0\.72;/);
  assert.match(keyframes("pl-fa"), /48%\s*\{\s*transform: translate\(3px, 0\);\s*opacity: 0\.45;/);
  assert.match(keyframes("pl-fb"), /36%\s*\{\s*transform: translate\(6px, 0\);\s*opacity: 0\.72;/);
  assert.match(keyframes("pl-fb"), /56%\s*\{\s*transform: translate\(-3px, 0\);\s*opacity: 0\.45;/);
  assert.match(keyframes("pl-ma"), /28%\s*\{\s*transform: translate\(3px, -1\.5px\);/);
  assert.match(keyframes("pl-ma"), /52%\s*\{\s*transform: translate\(-1\.5px, 0\.5px\);/);
  assert.match(keyframes("pl-mb"), /36%\s*\{\s*transform: translate\(-3px, 1\.5px\);/);
  assert.match(keyframes("pl-mb"), /60%\s*\{\s*transform: translate\(1\.5px, -0\.5px\);/);
});

test("reduced motion stops the scan in index.css", () => {
  assert.match(css, /@media \(prefers-reduced-motion: reduce\)\s*\{[^@]*\.pl-beam[^}]*\{[^}]*animation: none !important;/s);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\)\s*\{[^@]*\.pl-main-a[^}]*\{[^}]*animation: none !important;/s);
});

test("currentColor resolves to the text colour in both themes", () => {
  assert.match(css, /--color-bgw-ink:\s*var\(--sem-fg\)/);
  assert.match(css, /--sem-fg:\s*#15191a/);
  assert.match(css, /--sem-fg:\s*#f2f3f4/);
});

test("the old blue/purple gradient brand is gone", () => {
  for (const markup of [mark, logo]) {
    assert.doesNotMatch(markup, /#092355|#09c7f9|#0b2c95|#0094ff|#04beff|#310d93|#702ffd/i);
    assert.doesNotMatch(markup, /--comp-brand-/);
  }
});
