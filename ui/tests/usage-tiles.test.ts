import assert from "node:assert/strict";
import test from "node:test";
import type { UsageSummaryRow } from "../src/lib/api.ts";
import type { BoardAccount } from "../src/pages/usage/board-model.ts";
import { capacityHeadline, limitLeft, nextToRunOut, providerCapacity, timeSpan } from "../src/pages/usage/capacity.ts";
import { buildRequestFlow } from "../src/pages/usage/flow-model.ts";

const HOUR = 3_600_000;
const NOW = 1_800_000_000_000;

function account(key: string, provider: string, used: number | null, overrides: Partial<BoardAccount> = {}): BoardAccount {
  return {
    key,
    connectionId: key,
    provider,
    providerLabel: `${provider} (OAuth)`,
    accountName: key,
    isActive: true,
    refusal: null,
    backoffLevel: 0,
    worstWindow: null,
    operatorBars: used === null ? [] : [{ id: "cap", label: "Cap", percent: used, detail: "", resets_at: null, exhausted: used >= 100 }],
    hasLimits: used !== null,
    earliestHitAt: null,
    isAtRisk: false,
    status: used !== null && used >= 100 ? "exhausted" : "healthy",
    ...overrides,
  } as BoardAccount;
}

const atRisk = (hours: number) => ({ isAtRisk: true, status: "at_risk" as const, earliestHitAt: NOW + hours * HOUR });

test("one account running out is not a provider problem while another can take over", () => {
  const providers = providerCapacity([account("a", "codex", 90, atRisk(3)), account("b", "codex", 10)]);
  assert.equal(providers[0]!.state, "ok");
  const headline = capacityHeadline(providers, "ready", NOW);
  assert.equal(headline.tone, "mint");
  assert.equal(headline.detail, "One codex account runs out in 3 hours. Others can take over.");
});

test("a provider runs low only when all its active accounts do, and out when none can serve", () => {
  const low = providerCapacity([
    account("a", "codex", 90, atRisk(3)),
    account("b", "codex", 80, atRisk(9)),
    account("off", "codex", 0, { isActive: false }),
    account("c", "claude", 5),
  ]);
  assert.deepEqual(low.map(({ provider, state }) => [provider, state]), [["codex", "low"], ["claude", "ok"]]);
  assert.deepEqual(capacityHeadline(low, "ready", NOW), {
    tone: "amber",
    title: "codex will run out soon",
    detail: "About 9 hours left at this pace, and the limit resets later.",
  });
  const spent = providerCapacity([account("a", "codex", 100), account("c", "claude", 5)]);
  assert.equal(spent[0]!.state, "out");
  assert.equal(capacityHeadline(spent, "ready", NOW).title, "codex has no capacity left");
  const refused = providerCapacity([account("a", "codex", 100), account("b", "codex", 20, { refusal: "account_suspended" })]);
  assert.equal(refused[0]!.state, "out");
  assert.equal(capacityHeadline(refused, "ready", NOW).title, "codex cannot take requests");
});

test("the headline never claims room it cannot see", () => {
  const providers = providerCapacity([account("a", "claude", null)]);
  for (const knowledge of ["loading", "error", "admin_only"] as const) {
    assert.equal(capacityHeadline(providers, knowledge, NOW).tone, "cyan");
  }
  assert.equal(capacityHeadline([], "ready", NOW).title, "Connect your first provider");
});

test("the most urgent accounts come first", () => {
  const providers = providerCapacity([
    account("calm", "x", 10),
    account("fuller", "x", 60),
    account("soon", "x", 40, atRisk(2)),
    account("later", "x", 70, atRisk(20)),
    account("empty", "x", 100),
    account("unlimited", "x", null),
  ]);
  assert.deepEqual(nextToRunOut(providers).map(({ key }) => key), ["empty", "soon", "later", "fuller", "calm"]);
  assert.equal(limitLeft(account("a", "x", 32)), 68);
  assert.equal(timeSpan(HOUR / 2), "under an hour");
  assert.equal(timeSpan(72 * HOUR), "3 days");
});

function row(provider: string, model: string, requests: number): UsageSummaryRow {
  return { provider, model, requests, errors: 0, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0, cost_micros: 0, avg_latency_ms: 0 };
}

test("the request flow accounts for every request on both sides", () => {
  const rows = [
    row("a", "m1", 50), row("a", "m2", 10), row("b", "m1", 20), row("c", "m3", 15), row("d", "m4", 5),
    row("e", "m5", 4), row("e", "m6", 3), row("", "typo", 7),
  ];
  const flow = buildRequestFlow(rows, (id) => id.toUpperCase(), (id) => id);
  assert.equal(flow.total, 114);
  assert.deepEqual(flow.sources.map(({ label, requests }) => [label, requests]), [
    ["A", 60], ["B", 20], ["C", 15], ["Other providers", 12], ["Never routed", 7],
  ]);
  assert.deepEqual(flow.targets.map(({ label, requests }) => [label, requests]), [
    ["m1", 70], ["m3", 15], ["m2", 10], ["m4", 5], ["Other models", 14],
  ]);
  assert.equal(flow.links.reduce((sum, link) => sum + link.requests, 0), flow.total);
});
