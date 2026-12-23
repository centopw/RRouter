import assert from "node:assert/strict";
import { test } from "node:test";
import {
  advice,
  attemptLabel,
  attemptLine,
  buildRequestPath,
  groupAttempts,
  groupError,
  groupLine,
  errorText,
  heroSummary,
  ordinal,
  parseRouteStep,
  positionText,
  requestFigures,
  timeText,
  tokensPerSecondLabel,
} from "../src/components/request-inspector/panel-model.ts";
import type { RequestAttempt } from "../src/lib/api.ts";

function attempt(over: Partial<RequestAttempt> & Pick<RequestAttempt, "attempt">): RequestAttempt {
  return {
    ts: 0,
    provider: "openai",
    model: "gpt-4.1",
    connection_id: null,
    status: 200,
    error: null,
    latency_ms: 900,
    ...over,
  };
}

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

test("parseRouteStep reads each trail form the router writes", () => {
  assert.deepEqual(parseRouteStep("combo auto (fallback): openai/gpt-4.1, anthropic/claude-haiku-4-5"), {
    kind: "combo",
    name: "auto",
    strategy: "fallback",
    models: ["openai/gpt-4.1", "anthropic/claude-haiku-4-5"],
  });
  assert.deepEqual(parseRouteStep("alias fast -> openai/gpt-5.6-luna"), {
    kind: "alias",
    name: "fast",
    target: "openai/gpt-5.6-luna",
  });
  assert.deepEqual(parseRouteStep("fallback openai/gpt-4.1 -> anthropic/claude-haiku-4-5 (429)"), {
    kind: "fallback",
    from: "openai/gpt-4.1",
    to: "anthropic/claude-haiku-4-5",
    reason: "429",
  });
  assert.deepEqual(parseRouteStep("free pool trial: openai/gpt-4.1-mini, gemini/gemini-2.5-flash"), {
    kind: "pool",
    reference: "trial",
    models: ["openai/gpt-4.1-mini", "gemini/gemini-2.5-flash"],
  });
  assert.deepEqual(parseRouteStep("something new"), { kind: "note", text: "something new" });
});

test("buildRequestPath marks each combo candidate tried, chosen or skipped", () => {
  const path = buildRequestPath(
    ["combo auto (fallback): openai/gpt-4.1, anthropic/claude-haiku-4-5, gemini/gemini-2.5-pro"],
    [
      attempt({ attempt: 1, provider: "openai", model: "gpt-4.1", status: 429, error: "rate limited" }),
      attempt({ attempt: 2, provider: "anthropic", model: "claude-haiku-4-5", latency_ms: 1200 }),
    ],
    "anthropic/claude-haiku-4-5",
  );
  assert.equal(path.hops.length, 1);
  const hop = path.hops[0]!;
  if (hop.kind !== "combo") throw new Error("expected a combo hop");
  assert.deepEqual(
    hop.candidates.map((candidate) => [candidate.ref, candidate.state]),
    [
      ["openai/gpt-4.1", "tried"],
      ["anthropic/claude-haiku-4-5", "chosen"],
      ["gemini/gemini-2.5-pro", "skipped"],
    ],
  );
  assert.equal(hop.candidates[0]!.attempts[0]!.error, "rate limited");
  assert.equal(hop.candidates[1]!.attempts[0]!.latency_ms, 1200);
  assert.equal(path.answered?.attempt, 2);
  assert.deepEqual(path.loose, []);
});

test("a candidate's tries stay separate when another candidate ran between them", () => {
  const path = buildRequestPath(
    ["combo auto (fallback): openai/gpt-4.1, openai/gpt-4o"],
    [
      attempt({ attempt: 1, model: "gpt-4.1", status: 429 }),
      attempt({ attempt: 2, model: "gpt-4o", status: 429 }),
      attempt({ attempt: 3, model: "gpt-4.1", status: 429 }),
      attempt({ attempt: 4, model: "gpt-4o", status: 500 }),
    ],
    "",
  );
  const hop = path.hops[0]!;
  if (hop.kind !== "combo") throw new Error("expected a combo hop");
  assert.deepEqual(
    hop.candidates.map((candidate) => [candidate.ref, candidate.attempts.map((entry) => entry.attempt)]),
    [
      ["openai/gpt-4.1", [1, 3]],
      ["openai/gpt-4o", [2, 4]],
    ],
  );
  assert.deepEqual(
    hop.candidates.map((candidate) => groupAttempts(candidate.attempts, attemptLabel).length),
    [2, 2],
  );
});

test("buildRequestPath keeps an attempt that matches no candidate", () => {
  const path = buildRequestPath(
    ["combo auto (fallback): openai/gpt-4.1"],
    [
      attempt({ attempt: 1, provider: "openai", model: "gpt-4.1", status: 500 }),
      attempt({ attempt: 2, provider: "openai", model: "gpt-4o" }),
    ],
    "openai/gpt-4o",
  );
  assert.equal(path.loose.length, 1);
  assert.equal(path.loose[0]!.attempt, 2);
  assert.equal(path.answered?.attempt, 2);
});

test("buildRequestPath leaves a direct request with no hops", () => {
  const path = buildRequestPath([], [attempt({ attempt: 1, latency_ms: 640 })], "openai/gpt-4.1");
  assert.deepEqual(path.hops, []);
  assert.equal(path.answered?.latency_ms, 640);
});

test("heroSummary names the provider, the try and the model that answered", () => {
  const answered = { provider: "Vertex mirror", attempts: 1, model: "gemini/gemini-2.5-pro" };
  assert.deepEqual(
    heroSummary({ status: 200, error: null, latency_ms: 1234, ttft_ms: 0, output_tokens: 96 }, answered),
    {
      tone: "mint",
      sentence: "Vertex mirror answered in 1.2 s",
      detail: "gemini/gemini-2.5-pro",
      error: null,
      next: null,
    },
  );
  assert.deepEqual(
    heroSummary(
      { status: 200, error: null, latency_ms: 2420, ttft_ms: 420, output_tokens: 300 },
      answered,
    ).detail,
    "gemini/gemini-2.5-pro · 150 tok/s",
  );
  assert.equal(
    heroSummary(
      { status: 200, error: null, latency_ms: 900, ttft_ms: 0, output_tokens: 96 },
      { provider: "Primary OpenAI", attempts: 2, model: "openai/gpt-4.1" },
    ).sentence,
    "Answered on the 2nd try by Primary OpenAI",
  );
});

test("heroSummary reports a refusal with the message inside the upstream error", () => {
  const raw = 'upstream openai returned 429: {"error":{"message":"usage_limit_reached","type":"rate_limit_error"}}';
  const summary = heroSummary(
    { status: 429, error: raw, latency_ms: 120, ttft_ms: 0, output_tokens: 0 },
    { provider: "Primary OpenAI", attempts: 1, model: "openai/gpt-5.6-luna" },
  );
  assert.equal(summary.tone, "coral");
  assert.equal(summary.detail, null);
  assert.equal(summary.sentence, "Primary OpenAI refused it: 429");
  assert.equal(summary.error, "usage_limit_reached");
  assert.match(summary.next ?? "", /limit/);
  assert.equal(
    heroSummary(
      { status: 0, error: null, latency_ms: 0, ttft_ms: 0, output_tokens: 0 },
      { provider: "Team Anthropic", attempts: 1, model: "anthropic/claude-sonnet-4-5" },
    ).sentence,
    "Team Anthropic never answered",
  );
});

test("errorText keeps text it cannot parse and digs the message out of JSON", () => {
  assert.equal(errorText(null), null);
  assert.equal(errorText("upstream timed out"), "upstream timed out");
  assert.equal(
    errorText('upstream openai returned 429: {"error":{"message":"usage_limit_reached"}}'),
    "usage_limit_reached",
  );
  assert.equal(errorText('vertex refused it: {"detail":"quota"}'), 'vertex refused it: {"detail":"quota"}');
  assert.equal(errorText('{"ok":true}'), '{"ok":true}');
});

test("timeText writes short times in milliseconds and long ones in seconds", () => {
  assert.equal(timeText(401), "401 ms");
  assert.equal(timeText(1110), "1.1 s");
  assert.equal(timeText(12_400), "12.4 s");
});

test("consecutive tries of one ref and status collapse into a single step", () => {
  const runs = [
    attempt({ attempt: 1, status: 429, error: 'upstream openai returned 429: {"error":{"message":"usage_limit_reached"}}' }),
    attempt({ attempt: 2, status: 429, error: "usage_limit_reached" }),
    attempt({ attempt: 3, status: 429 }),
    attempt({ attempt: 4, status: 500, latency_ms: 120 }),
    attempt({ attempt: 5, status: 200 }),
  ];
  const groups = groupAttempts(runs, attemptLabel);
  assert.deepEqual(
    groups.map((group) => [group.ref, group.status, group.attempts.length]),
    [
      ["openai/gpt-4.1", 429, 3],
      ["openai/gpt-4.1", 500, 1],
      ["openai/gpt-4.1", 200, 1],
    ],
  );
  assert.equal(groupLine(groups[0]!, 5), "Tried 3 times · 429 each time");
  assert.equal(groupLine(groups[1]!, 5), "Try 4 · 500 in 120 ms");
  assert.equal(groupError(groups[0]!), "usage_limit_reached");

  const mixed = groupAttempts(
    [
      attempt({ attempt: 1, model: "gpt-4.1", status: 429 }),
      attempt({ attempt: 2, model: "gpt-4o", status: 429 }),
      attempt({ attempt: 3, model: "gpt-4.1", status: 429 }),
    ],
    attemptLabel,
  );
  assert.deepEqual(
    mixed.map((group) => [group.ref, group.attempts.length]),
    [
      ["openai/gpt-4.1", 1],
      ["openai/gpt-4o", 1],
      ["openai/gpt-4.1", 1],
    ],
  );

  const interleaved = groupAttempts(
    [
      attempt({ attempt: 1, model: "gpt-4.1", status: 429 }),
      attempt({ attempt: 3, model: "gpt-4.1", status: 429 }),
    ],
    attemptLabel,
  );
  assert.deepEqual(
    interleaved.map((group) => group.attempts.map((entry) => entry.attempt)),
    [[1], [3]],
  );

  const silent = groupAttempts(
    [attempt({ attempt: 1, status: 0, latency_ms: 0 }), attempt({ attempt: 2, status: 0, latency_ms: 0 })],
    attemptLabel,
  );
  assert.equal(groupLine(silent[0]!, 2), "Tried 2 times · no answer each time");
});

test("attemptLine names the try only when the request made several", () => {
  assert.equal(attemptLine({ attempt: 1, status: 200, latency_ms: 401 }, 1), "200 in 401 ms");
  assert.equal(attemptLine({ attempt: 2, status: 200, latency_ms: 401 }, 3), "Try 2 · 200 in 401 ms");
  assert.equal(attemptLine({ attempt: 1, status: 0, latency_ms: 0 }, 1), "No response");
});

test("advice reads a context-window error before the bare status", () => {
  assert.match(advice(400, "This model's maximum context length is 8192 tokens") ?? "", /context window/);
  assert.equal(advice(400, "bad request"), null);
});

test("requestFigures omits zero cache and reasoning, and never prints $0 for an unpriced model", () => {
  const figures = requestFigures({
    input_tokens: 812,
    output_tokens: 96,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    reasoning_tokens: 0,
    reasoning_effort: null,
    cost_micros: 0,
  });
  assert.deepEqual(figures, [
    { label: "Tokens in", value: "812", note: null },
    { label: "Tokens out", value: "96", note: null },
    { label: "Cost", value: "No price known", note: null, quiet: true },
  ]);

  const cached = requestFigures({
    input_tokens: 2048,
    output_tokens: 512,
    cache_read_tokens: 1536,
    cache_write_tokens: 256,
    reasoning_tokens: 300,
    reasoning_effort: "high",
    cost_micros: 4200,
  });
  assert.equal(cached[0]!.note, "1,536 from cache · 256 written");
  assert.equal(cached[1]!.note, "300 reasoning · high");
  assert.equal(cached[2]!.value, "$0.0042");
});

test("buildRequestPath gives a skipped candidate the reason the trail recorded for it", () => {
  const path = buildRequestPath(
    [
      "combo auto (fallback): openai/gpt-4.1, anthropic/claude-haiku-4-5",
      "fallback openai/gpt-4.1 -> anthropic/claude-haiku-4-5 (account at its limit)",
    ],
    [attempt({ attempt: 1, provider: "anthropic", model: "claude-haiku-4-5" })],
    "anthropic/claude-haiku-4-5",
  );
  const hop = path.hops[0]!;
  if (hop.kind !== "combo") throw new Error("expected a combo hop");
  assert.deepEqual(
    hop.candidates.map((candidate) => [candidate.ref, candidate.state, candidate.reason]),
    [
      ["openai/gpt-4.1", "skipped", "account at its limit"],
      ["anthropic/claude-haiku-4-5", "chosen", null],
    ],
  );
  assert.equal(path.total, 1);
});

test("requestFigures stays empty when nothing was counted, so a refusal keeps the hero alone", () => {
  assert.deepEqual(
    requestFigures({
      input_tokens: 0,
      output_tokens: 0,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
      reasoning_effort: null,
      cost_micros: 0,
    }),
    [],
  );
});

test("positionText and ordinal keep the panel's numbers readable", () => {
  assert.equal(positionText("3 / 16"), "3 of 16");
  assert.equal(ordinal(2), "2nd");
  assert.equal(ordinal(11), "11th");
  assert.equal(ordinal(21), "21st");
});
