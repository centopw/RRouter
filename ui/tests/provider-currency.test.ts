import assert from "node:assert/strict";
import { test } from "node:test";
import {
  CURRENCY_PRESETS,
  currencyCodeProblem,
  currencyHint,
  currencyPreset,
  currencyRateFor,
  currencySettingsDirty,
  formatUnits,
  unitsProblem,
  unitsToUsdRate,
  usdRateToUnits,
} from "../src/pages/providers/types.ts";

test("currency presets carry their default units per USD", () => {
  assert.deepEqual(
    CURRENCY_PRESETS.map((preset) => [preset.code, preset.units]),
    [
      ["USD", 1],
      ["VND", 26000],
      ["EUR", 0.92],
      ["GBP", 0.79],
      ["CNY", 7.2],
      ["JPY", 150],
      ["KRW", 1400],
      ["INR", 84],
    ],
  );
  assert.equal(currencyPreset("vnd")?.units, 26000);
  assert.equal(currencyPreset("AUD"), null);
});

test("units and usd_rate round-trip without float noise", () => {
  assert.equal(usdRateToUnits("0.0001"), "10000");
  assert.equal(unitsToUsdRate("10000"), 0.0001);
  assert.equal(usdRateToUnits(1 / 26000), "26000");
  assert.equal(unitsToUsdRate("26000"), 1 / 26000);
  assert.equal(usdRateToUnits("1.0869565217391304"), "0.92");
  assert.equal(usdRateToUnits("0"), "");
  assert.equal(unitsToUsdRate("0"), null);
});

test("dirty detection compares units with a relative tolerance", () => {
  assert.equal(currencySettingsDirty("VND", "26000", "VND", 1 / 26000), false);
  assert.equal(currencySettingsDirty("vnd", "26000.0001", "VND", 1 / 26000), false);
  assert.equal(currencySettingsDirty("VND", "26001", "VND", 1 / 26000), true);
  assert.equal(currencySettingsDirty("EUR", "0.92", "EUR", 1 / 0.92), false);
  assert.equal(currencySettingsDirty("GBP", "0.92", "EUR", 1 / 0.92), true);
  assert.equal(currencySettingsDirty("VND", "", "VND", 1 / 26000), true);
});

test("USD is fixed at 1 whatever units are typed", () => {
  assert.equal(currencyRateFor("USD", "26000"), 1);
  assert.equal(currencyRateFor("usd", ""), 1);
  assert.equal(currencyRateFor("VND", "26000"), 1 / 26000);
});

test("Other currency codes keep 2–8 letters or digits and units stay positive", () => {
  assert.equal(currencyCodeProblem("AUD"), null);
  assert.equal(currencyCodeProblem("X1"), null);
  assert.notEqual(currencyCodeProblem(""), null);
  assert.notEqual(currencyCodeProblem("A"), null);
  assert.notEqual(currencyCodeProblem("ABCDEFGH1"), null);
  assert.notEqual(currencyCodeProblem("US D"), null);
  assert.equal(unitsProblem("26000"), null);
  assert.equal(unitsProblem("0.92"), null);
  assert.notEqual(unitsProblem("0"), null);
  assert.notEqual(unitsProblem(""), null);
  assert.notEqual(unitsProblem("abc"), null);
});

test("hint names the code, thousands-separated rate and USD costs", () => {
  assert.equal(formatUnits("26000"), "26,000");
  assert.equal(
    currencyHint("VND", "26000"),
    "Model prices this provider publishes in VND are converted to USD at 1 USD = 26,000 VND when models are next synced; costs stay in USD.",
  );
  assert.match(currencyHint("USD", "1"), /costs stay in USD/);
});
