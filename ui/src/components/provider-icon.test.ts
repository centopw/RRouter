import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { PROVIDER_BRANDS } from "./provider-brands";
import { ENDPOINT_GLYPH_PATH, ProviderIcon } from "./provider-icon";

const render = (provider: string) => renderToStaticMarkup(createElement(ProviderIcon, { provider }));

test("every built-in provider draws its own logo inline", () => {
  for (const [provider, brand] of Object.entries(PROVIDER_BRANDS)) {
    const html = render(provider);
    assert.match(html, /^<svg\b/, provider);
    assert.ok(html.includes(brand.path), provider);
  }
});

test("a provider without a built-in logo asks the gateway for its site icon, never a third party", () => {
  assert.match(render("acme ai"), /^<img\b.*src="\/api\/models\/providers\/acme%20ai\/icon"/);
});

test("an endpoint with no provider of its own gets the neutral glyph", () => {
  const html = render("");
  assert.match(html, /^<svg\b/);
  assert.ok(html.includes(ENDPOINT_GLYPH_PATH));
});
