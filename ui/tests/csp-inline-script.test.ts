import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");

test("index.html loads no inline script, which the CSP script-src self would block", () => {
  const scripts = html.match(/<script\b[^>]*>/gi) ?? [];
  for (const tag of scripts) {
    assert.match(tag, /\bsrc\s*=/, "inline <script> in index.html: " + tag);
  }
});

test("index.html loads the theme bootstrap as a classic script before the module entry", () => {
  const theme = html.indexOf('src="/app/theme-init.js"');
  const entry = html.indexOf('type="module"');
  assert.ok(theme >= 0, "theme-init.js script is missing");
  assert.ok(entry >= 0 && theme < entry, "theme-init.js must load before the module entry");
  assert.ok(!/type\s*=\s*["']module["'][^>]*theme-init/.test(html), "theme-init.js must not be a module");
});
