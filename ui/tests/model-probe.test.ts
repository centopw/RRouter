import assert from "node:assert/strict";
import { test } from "node:test";
import type { Detected } from "../src/lib/api";
import {
  DEFAULT_CEILING,
  DEFAULT_KINDS,
  MAX_CEILING,
  clampCeiling,
  costNote,
  detectedChanges,
  estimateProbeTokens,
  formatFact,
  modelFacts,
  runCounts,
} from "../src/components/model-probe/helpers.ts";

test("a default run stays off the context ladder and out of recall", () => {
  assert.ok(!DEFAULT_KINDS.includes("context"));
  assert.ok(!DEFAULT_KINDS.includes("recall"));
  const estimate = estimateProbeTokens(DEFAULT_KINDS, DEFAULT_CEILING, 8_192);
  assert.equal(estimate.output, 8_192);
  assert.ok(estimate.prompt < 2_000, `prompt should be a few small turns, got ${estimate.prompt}`);
});

test("the context probe's estimate sums every ladder step up to the ceiling plus four bisects", () => {
  const estimate = estimateProbeTokens(["context"], 65_536);
  const steps = 8_192 + 16_384 + 32_768 + 65_536;
  assert.equal(estimate.prompt, steps + 4 * 65_536);
  assert.equal(estimate.output, 0);
});

test("recall is estimated from three haystacks at 80% of the ceiling", () => {
  const estimate = estimateProbeTokens(["recall"], 131_072);
  assert.equal(estimate.prompt, 3 * Math.floor(131_072 * 0.8));
});

test("max_output reserves the known ceiling, and 32K when the model has none", () => {
  assert.equal(estimateProbeTokens(["max_output"], DEFAULT_CEILING, 4_096).output, 4_096);
  assert.equal(estimateProbeTokens(["max_output"], DEFAULT_CEILING, null).output, 32_768);
});

test("the estimate never exceeds the ceiling it was given", () => {
  const low = estimateProbeTokens(["context"], 16_384).prompt;
  const high = estimateProbeTokens(["context"], 1_048_576).prompt;
  assert.ok(low < high);
  assert.equal(low, 8_192 + 16_384 + 4 * 16_384);
});

test("nothing selected estimates nothing and says so", () => {
  assert.deepEqual(estimateProbeTokens([], 131_072), { prompt: 0, output: 0, total: 0 });
  assert.equal(costNote([], 131_072), "nothing selected");
});

test("costNote names both directions when both are spent", () => {
  const note = costNote(["max_output"], 131_072, 32_768);
  assert.match(note, /^up to ~256 prompt tokens in, ~32\.8K output tokens out/);
});

test("clampCeiling pins the API's accepted range", () => {
  assert.equal(clampCeiling(Number.NaN), DEFAULT_CEILING);
  assert.equal(clampCeiling(0), 8_192);
  assert.equal(clampCeiling(2_000_000), MAX_CEILING);
  assert.equal(clampCeiling(65_535.6), 65_536);
});

const DETECTED: Detected = {
  context: 200_000,
  max_output: 8_192,
  vision: true,
  tools: false,
  reasoning: true,
  structured: true,
};

test("only applyable fields with a detected value are offered to apply", () => {
  const changes = detectedChanges(DETECTED, {});
  assert.deepEqual(
    changes.map((change) => change.field),
    ["context", "max_output", "vision", "tools", "reasoning"],
  );
  assert.ok(!changes.some((change) => (change.field as string) === "structured"));
  assert.equal(detectedChanges(null, {}).length, 0);
});

test("a change is detected only when it differs from the stored fact", () => {
  const changes = detectedChanges(DETECTED, {
    context: 200_000,
    max_output: 4_096,
    vision: true,
    tools: true,
    reasoning: null,
  });
  const byField = new Map(changes.map((change) => [change.field, change.changed]));
  assert.equal(byField.get("context"), false);
  assert.equal(byField.get("max_output"), true);
  assert.equal(byField.get("vision"), false);
  assert.equal(byField.get("tools"), true);
  assert.equal(byField.get("reasoning"), true);
});

test("modelFacts reads only the facts an apply can write", () => {
  const facts = modelFacts({
    ref: "openai/gpt-4o",
    provider: "openai",
    code: "openai",
    id: "gpt-4o",
    display: "GPT-4o",
    context: 128_000,
    max_output: 16_384,
    capabilities: {
      vision: true,
      pdf: false,
      audio_input: false,
      video_input: false,
      image_output: false,
      audio_output: false,
      tools: true,
      reasoning: false,
      search: false,
    },
    cost: null,
    source: "catalog",
    enabled: true,
    available: true,
    deprecated: false,
  });
  assert.equal(facts.context, 128_000);
  assert.equal(facts.max_output, 16_384);
  assert.equal(facts.vision, true);
  assert.equal(facts.reasoning, false);
  assert.ok(!("structured" in facts));
});

test("formatFact renders capabilities and token counts distinctly", () => {
  assert.equal(formatFact("vision", true), "yes");
  assert.equal(formatFact("tools", false), "no");
  assert.equal(formatFact("context", 200_000), "200K tokens");
  assert.equal(formatFact("context", null), "—");
});

test("runCounts tallies every status", () => {
  const counts = runCounts([
    { kind: "vision", status: "pass", latency_ms: 10, detail: "", data: {} },
    { kind: "tools", status: "fail", latency_ms: 10, detail: "", data: {} },
    { kind: "tools", status: "fail", latency_ms: 10, detail: "", data: {} },
    { kind: "reasoning", status: "error", latency_ms: 10, detail: "", data: {} },
    { kind: "structured", status: "skipped", latency_ms: 0, detail: "", data: {} },
  ]);
  assert.deepEqual(counts, { pass: 1, fail: 2, error: 1, skipped: 1 });
});
