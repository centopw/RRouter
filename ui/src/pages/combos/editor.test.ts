import assert from "node:assert/strict";
import { test } from "node:test";
import type { ExplainCandidate, ExplainRouteResponse, ExplainRouteStep } from "../../lib/api";
import { previewOutcome, previewTotals, summariseRoute } from "../../components/route-preview";
import { formProblem } from "./shared";

function explained(
  route: ExplainRouteStep[],
  candidates: ExplainCandidate[],
): ExplainRouteResponse {
  return {
    model: "combo:prod-chat",
    stream: false,
    strategy: "fallback",
    subscription_reserve_percent: 0,
    capacity_hints: 0,
    route,
    candidates,
  };
}

function candidate(provider: string, model: string, connectionId: string | null = "conn-1"): ExplainCandidate {
  return {
    provider,
    model,
    connection_id: connectionId,
    priority: 1,
    dialect: "openai",
    subscription_used_percent: null,
    subscription_resets_at: null,
  };
}

test("a combo needs a name before it can be saved", () => {
  assert.equal(formProblem("   ", ["openai/gpt-4.1"], "fallback", ""), "Give the combo a name.");
});

test("a combo needs at least one target", () => {
  assert.equal(
    formProblem("prod-chat", [], "fallback", ""),
    "Add at least one model, combo, alias, or free target.",
  );
});

test("a combo cannot list itself, with or without the combo: prefix", () => {
  assert.equal(
    formProblem("prod-chat", ["prod-chat"], "fallback", ""),
    "A combo cannot list itself as a target.",
  );
  assert.equal(
    formProblem("prod-chat", ["combo:Prod-Chat"], "fallback", ""),
    "A combo cannot list itself as a target.",
  );
});

test("smart routing needs a router model that is not the combo itself", () => {
  assert.equal(
    formProblem("prod-chat", ["openai/gpt-4.1"], "smart", ""),
    "Choose a router model for smart routing.",
  );
  assert.equal(
    formProblem("prod-chat", ["openai/gpt-4.1"], "smart", "combo:prod-chat"),
    "A combo cannot use itself as its router.",
  );
});

test("a filled-in combo reports no problem", () => {
  assert.equal(formProblem("prod-chat", ["openai/gpt-4.1"], "fallback", ""), null);
  assert.equal(formProblem("prod-chat", ["openai/gpt-4.1"], "smart", "openai/gpt-4.1-mini"), null);
});

test("a target that has not answered yet reads as still resolving", () => {
  const summary = summariseRoute("openai/gpt-4.1", { loading: true });
  assert.equal(summary.state, "pending");
  assert.equal(summary.headline, "Resolving…");
  assert.deepEqual(summary.details, []);
});

test("a failed explain shows why the target cannot route", () => {
  const summary = summariseRoute("openai/nope", {
    error: new Error("model-not-found: no such model"),
    loading: false,
  });
  assert.equal(summary.state, "error");
  assert.equal(summary.headline, "Cannot route");
  assert.deepEqual(summary.details, ["model-not-found: no such model"]);
});

test("a plain provider model routes straight to itself", () => {
  const summary = summariseRoute("openai/gpt-4.1", {
    data: explained([], [candidate("openai", "gpt-4.1")]),
    loading: false,
  });
  assert.equal(summary.state, "self");
  assert.equal(summary.headline, "Routes directly");
  assert.deepEqual(summary.details, []);
});

test("two accounts behind one plain model still count as a direct route", () => {
  const summary = summariseRoute("openai/gpt-4.1", {
    data: explained(
      [],
      [candidate("openai", "gpt-4.1", "conn-1"), candidate("openai", "gpt-4.1", "conn-2")],
    ),
    loading: false,
  });
  assert.equal(summary.state, "self");
  assert.equal(summary.headline, "Routes directly");
  assert.deepEqual(summary.details, []);
});

test("a nested combo expands to its models in order", () => {
  const summary = summariseRoute("combo:inner", {
    data: explained(
      [
        {
          kind: "combo",
          name: "inner",
          strategy: "fallback",
          models: ["openai/gpt-4.1", "anthropic/claude-haiku-4-5"],
          summary: "combo inner",
        },
      ],
      [candidate("openai", "gpt-4.1")],
    ),
    loading: false,
  });
  assert.equal(summary.state, "expanded");
  assert.equal(summary.headline, "Expands");
  assert.deepEqual(summary.details, [
    "Combo inner (fallback) tries 2 models: openai/gpt-4.1 → anthropic/claude-haiku-4-5.",
  ]);
});

test("a long combo expansion names the first three models and counts the rest", () => {
  const summary = summariseRoute("combo:wide", {
    data: explained(
      [
        {
          kind: "combo",
          name: "wide",
          strategy: "round_robin",
          models: ["a/one", "a/two", "a/three", "a/four"],
          summary: "combo wide",
        },
      ],
      [candidate("a", "one")],
    ),
    loading: false,
  });
  assert.deepEqual(summary.details, ["Combo wide (round_robin) tries 4 models: a/one → a/two → a/three → +1 more."]);
});

test("an alias target shows where the alias points", () => {
  const summary = summariseRoute("fast", {
    data: explained(
      [{ kind: "alias", name: "fast", target: "openai/gpt-4.1", summary: "alias fast" }],
      [candidate("openai", "gpt-4.1")],
    ),
    loading: false,
  });
  assert.equal(summary.state, "expanded");
  assert.deepEqual(summary.details, ["Alias fast goes to openai/gpt-4.1."]);
});

test("a free pool target lists what the pool offers and fails loudly when it is empty", () => {
  const offered = summariseRoute("free", {
    data: explained(
      [{ kind: "free_pool", reference: "free", models: ["groq/llama-3.3"], summary: "free pool" }],
      [candidate("groq", "llama-3.3", "free:groq")],
    ),
    loading: false,
  });
  assert.deepEqual(offered.details, ["Free pool free offers 1 model: groq/llama-3.3."]);

  const empty = summariseRoute("free", {
    data: explained([{ kind: "free_pool", reference: "free", models: [], summary: "free pool" }], []),
    loading: false,
  });
  assert.equal(empty.state, "blocked");
  assert.deepEqual(empty.details, [
    "No active connection serves this target right now.",
    "Free pool free has no enabled accounts.",
  ]);
});

test("a target with no active connection is reported as unable to route", () => {
  const summary = summariseRoute("openai/gpt-4.1", { data: explained([], []), loading: false });
  assert.equal(summary.state, "blocked");
  assert.equal(summary.headline, "Cannot route");
  assert.equal(summary.details[0], "No active connection serves this target right now.");
});

test("a model that resolves through a group naming another ref explains the mapping", () => {
  const summary = summariseRoute("gpt-4.1-mini", {
    data: explained([], [candidate("openai", "gpt-4.1-mini")]),
    loading: false,
  });
  assert.equal(summary.state, "expanded");
  assert.equal(summary.headline, "One account answers");
  assert.deepEqual(summary.details, ["Resolves to openai/gpt-4.1-mini."]);
});

test("the preview collapses to one line only when every target is direct", () => {
  const allDirect = previewTotals([
    { ref: "a/one", state: "self", headline: "Routes directly", details: [] },
    { ref: "a/two", state: "self", headline: "Routes directly", details: [] },
  ]);
  assert.deepEqual(allDirect, { allSelf: true, blocked: 0, expanded: 0 });

  const mixed = previewTotals([
    { ref: "a/one", state: "self", headline: "Routes directly", details: [] },
    { ref: "combo:x", state: "blocked", headline: "Cannot route", details: ["no"] },
    { ref: "combo:y", state: "expanded", headline: "Expands", details: ["combo y"] },
  ]);
  assert.deepEqual(mixed, { allSelf: false, blocked: 1, expanded: 1 });

  assert.equal(previewTotals([]).allSelf, false);
});

const direct = (ref: string) => ({
  ref,
  state: "self" as const,
  headline: "Routes directly",
  details: [],
});
const blockedRow = (ref: string) => ({
  ref,
  state: "blocked" as const,
  headline: "Cannot route",
  details: ["no"],
});

test("the outcome line stays away while everything can route", () => {
  assert.equal(previewOutcome([direct("a/one"), direct("a/two")]), null);
  assert.equal(previewOutcome([]), null);
});

test("a single blocked target says the request fails", () => {
  assert.equal(
    previewOutcome([blockedRow("openai/nope")]),
    "This target cannot route, so the request fails.",
  );
});

test("all targets blocked says every target is blocked, not that the chain moves on", () => {
  assert.equal(
    previewOutcome([blockedRow("a/nope"), blockedRow("b/nope")]),
    "None of the 2 targets can route, so the request fails.",
  );
});

test("a blocked target before one that can answer still falls through", () => {
  assert.equal(
    previewOutcome([blockedRow("a/nope"), direct("b/ok")]),
    "1 of 2 targets cannot route; the chain falls through to the next one that can.",
  );
});

test("a blocked target at the end does not promise a next one", () => {
  assert.equal(
    previewOutcome([direct("a/ok"), blockedRow("b/nope")]),
    "1 of 2 targets cannot route, so a request only fails if it gets that far.",
  );
});

test("a failed explain counts as blocked for the outcome line", () => {
  const failed = {
    ref: "a/nope",
    state: "error" as const,
    headline: "Cannot route",
    details: ["model-not-found"],
  };
  assert.equal(
    previewOutcome([failed, blockedRow("b/nope")]),
    "None of the 2 targets can route, so the request fails.",
  );
});
