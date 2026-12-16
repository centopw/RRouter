import assert from "node:assert/strict";
import { test } from "node:test";
import { callsLabel, contextModel } from "../src/lib/anatomy-model.ts";
import type { AnatomySection, RequestAnatomy } from "../src/lib/queries.ts";

function section(tokens: number, count = 1, bytes = tokens * 4): AnatomySection {
  return { bytes, tokens, count };
}

function anatomy(overrides: Partial<RequestAnatomy> = {}): RequestAnatomy {
  return {
    dialect: "openai_chat",
    total: section(1000, 10, 4000),
    system: section(100),
    tools: {
      ...section(600, 42),
      groups: [
        { name: "github", ...section(500, 40), top: [{ name: "mcp__github__search", bytes: 100, tokens: 60 }] },
        { name: "builtin", ...section(100, 2), top: [] },
      ],
    },
    messages: {
      ...section(300, 3),
      by_role: {
        user: section(120),
        assistant: section(80),
        tool: section(100),
      },
    },
    tool_calls: section(40),
    tool_results: { ...section(100), groups: [] },
    images: section(0, 0, 0),
    files: section(0, 0, 0),
    ...overrides,
  };
}

test("context model computes slice shares that sum to the total", () => {
  const model = contextModel(anatomy());
  const byKey = Object.fromEntries(model.slices.map((slice) => [slice.key, slice.share]));
  assert.equal(byKey.system, 10);
  assert.equal(byKey.tools, 60);
  assert.equal(byKey.user, 12);
  assert.equal(byKey.assistant, 8);
  assert.equal(byKey.tool, 10);
  assert.equal(byKey.other, undefined);
  assert.equal(model.totalTokens, 1000);
  assert.equal(model.toolShare, 60);
});

test("tool definitions are flagged when they are the largest share", () => {
  assert.equal(contextModel(anatomy()).toolsLargest, true);
  const systemHeavy = contextModel(
    anatomy({ system: section(800), tools: { ...section(100, 2), groups: [] } }),
  );
  assert.equal(systemHeavy.toolsLargest, false);
});

test("tool groups are sorted by tokens and labelled", () => {
  const model = contextModel(anatomy());
  assert.deepEqual(model.toolGroups.map((group) => group.name), ["github", "builtin"]);
  assert.equal(model.toolGroups[0]!.label, "github");
  assert.equal(model.toolGroups[1]!.label, "Built-in tools");
  assert.equal(model.toolGroups[0]!.count, 40);
  assert.equal(model.toolGroups[0]!.share, 50);
  assert.equal(model.toolGroups[0]!.top[0]!.name, "mcp__github__search");
  assert.equal(model.toolGroups[0]!.calls, null);
  assert.equal(callsLabel(model.toolGroups[0]!.calls), "—");
});

test("tool groups match per-group call counts when tool_calls.groups is present", () => {
  const model = contextModel(
    anatomy({
      tool_calls: {
        ...section(40, 3),
        groups: [{ name: "builtin", count: 3, tools: [{ name: "bash", count: 3 }] }],
      },
    }),
  );
  assert.equal(model.toolGroups[0]!.name, "github");
  assert.equal(model.toolGroups[0]!.calls, 0);
  assert.equal(callsLabel(model.toolGroups[0]!.calls), "0 calls");
  assert.equal(model.toolGroups[1]!.name, "builtin");
  assert.equal(model.toolGroups[1]!.calls, 3);
  assert.equal(callsLabel(model.toolGroups[1]!.calls), "3 calls");
  assert.equal(callsLabel(1), "1 call");
});

test("other absorbs bytes the sections do not account for", () => {
  const model = contextModel(anatomy({ total: section(2000, 20, 8000) }));
  const other = model.slices.find((slice) => slice.key === "other");
  assert.equal(other?.tokens, 1000);
  assert.equal(other?.share, 50);
});

test("window percentage only appears when a context window is known", () => {
  const without = contextModel(anatomy());
  assert.equal(without.window, null);
  const withWindow = contextModel(anatomy(), { contextWindow: 2000 });
  assert.equal(withWindow.window?.percent, 50);
  assert.equal(withWindow.window?.tokens, 2000);
});

test("actual usage rides alongside the estimate", () => {
  const model = contextModel(anatomy(), { inputTokens: 1234, cachedTokens: 800 });
  assert.deepEqual(model.actual, { input: 1234, cached: 800 });
  assert.equal(model.estimate, 1000);
});

test("an empty anatomy does not divide by zero", () => {
  const empty = section(0, 0, 0);
  const model = contextModel(
    anatomy({
      total: empty,
      system: empty,
      tools: { ...empty, groups: [] },
      messages: { ...empty, by_role: { user: empty, assistant: empty, tool: empty } },
      tool_calls: empty,
      tool_results: { ...empty, groups: [] },
      images: empty,
      files: empty,
    }),
  );
  assert.equal(model.totalTokens, 0);
  assert.equal(model.slices.length, 0);
  assert.equal(model.toolsLargest, false);
  assert.equal(model.window, null);
});
