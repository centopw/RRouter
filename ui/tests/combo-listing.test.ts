import assert from "node:assert/strict";
import { test } from "node:test";
import { listingWarning } from "../src/pages/combos/listing";

test("a combo member the provider dropped says so, a listed one stays quiet", () => {
  assert.equal(
    listingWarning({ state: "missing", provider: "openai" }),
    "No longer offered by openai",
  );
  assert.equal(listingWarning({ state: "custom_only", provider: "acme" }), "Not in acme's list");
  assert.equal(listingWarning({ state: "listed", provider: "openai" }), null);
  assert.equal(listingWarning({ state: "unknown", provider: "openai" }), null);
  assert.equal(listingWarning({ state: "missing", provider: null }), null);
});
