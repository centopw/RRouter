import assert from "node:assert/strict";
import { test } from "node:test";
import { tokensPerSecondLabel } from "../src/components/request-inspector-drawer.tsx";

test("tokensPerSecondLabel divides output tokens by generation seconds", () => {
  assert.equal(tokensPerSecondLabel(340, 10_000), "34 tok/s");
  assert.equal(tokensPerSecondLabel(100, 3_000), "33 tok/s");
  assert.equal(tokensPerSecondLabel(1, 4_000), null);
});

test("tokensPerSecondLabel hides when tokens or generation are zero, negative or missing", () => {
  assert.equal(tokensPerSecondLabel(0, 1_000), null);
  assert.equal(tokensPerSecondLabel(50, 0), null);
  assert.equal(tokensPerSecondLabel(-5, 1_000), null);
  assert.equal(tokensPerSecondLabel(50, -1_000), null);
  assert.equal(tokensPerSecondLabel(undefined, 1_000), null);
  assert.equal(tokensPerSecondLabel(50, null), null);
  assert.equal(tokensPerSecondLabel(Number.NaN, 1_000), null);
  assert.equal(tokensPerSecondLabel(50, Number.POSITIVE_INFINITY), null);
});
