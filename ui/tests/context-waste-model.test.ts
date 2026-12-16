import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ContextWaste, ContextWasteToolGroup } from "../src/lib/api.ts";
import { qk } from "../src/lib/queries.ts";
import { ToastProvider } from "../src/components/toast.tsx";
import { ContextEfficiencyCard } from "../src/pages/usage/context-efficiency-card.tsx";
import {
  buildClientRows,
  buildContextHeadline,
  defaultSortDirection,
  describeFinding,
  describeFindings,
  formatUsdEstimate,
  partitionWasteFindings,
  sortToolGroups,
} from "../src/pages/usage/context-waste-model.ts";

function sampleWaste(overrides: Partial<ContextWaste> = {}): ContextWaste {
  return {
    hours: 168,
    enabled: true,
    requests: 1204,
    sessions: 37,
    avg_total_tokens: 61_234,
    avg_system_tokens: 8_123,
    avg_tools_tokens: 30_211,
    tool_share_median: 0.47,
    unused_group_tokens: 1_830_000,
    est_wasted_usd_cached: 0.95,
    est_wasted_usd_uncached: 7.8,
    oversized_results: { requests: 210, tokens: 512_000 },
    tool_groups: [
      {
        name: "linear",
        kind: "mcp",
        requests: 412,
        sessions: 12,
        declared_tools: 31,
        avg_tokens: 6_400,
        total_tokens: 2_636_800,
        calls: 0,
        called_sessions: 0,
        unused: true,
        est_usd_cached: 0.95,
        est_usd_uncached: 7.8,
      },
      {
        name: "github",
        kind: "mcp",
        requests: 900,
        sessions: 25,
        declared_tools: 24,
        avg_tokens: 7_200,
        total_tokens: 6_480_000,
        calls: 42,
        called_sessions: 18,
        unused: false,
        est_usd_cached: 2.1,
        est_usd_uncached: 18.4,
      },
      {
        name: "builtin",
        kind: "builtin",
        requests: 1204,
        sessions: 37,
        declared_tools: 12,
        avg_tokens: 2_100,
        total_tokens: 2_528_400,
        calls: 310,
        called_sessions: 37,
        unused: false,
        est_usd_cached: 0.42,
        est_usd_uncached: 3.1,
      },
    ],
    by_client: [
      {
        client: "codex",
        requests: 304,
        sessions: 17,
        avg_total_tokens: 42_000,
        tool_share_median: 0.35,
        unused_group_tokens: 330_000,
      },
      {
        client: "claude-code",
        requests: 900,
        sessions: 20,
        avg_total_tokens: 70_000,
        tool_share_median: 0.5,
        unused_group_tokens: 1_500_000,
      },
    ],
    findings: [
      {
        kind: "unused_group",
        severity: "warn",
        group: "linear",
        client: null,
        requests: 412,
        sessions: 12,
        tokens: 2_636_800,
        avg_tokens: 6_400,
        est_usd_cached: 0.95,
        est_usd_uncached: 7.8,
        fingerprint: "unused_group:linear:-",
        dismissed: false,
      },
      {
        kind: "oversized_results",
        severity: "warn",
        requests: 210,
        tokens: 512_000,
        context_mode: false,
        fingerprint: "oversized_results:-:-",
        dismissed: false,
      },
      {
        kind: "heavy_group",
        severity: "info",
        group: "github",
        client: null,
        requests: 900,
        sessions: 25,
        tokens: 6_480_000,
        avg_tokens: 7_200,
        est_usd_cached: 2.1,
        est_usd_uncached: 18.4,
        fingerprint: "heavy_group:github:-",
        dismissed: false,
      },
      {
        kind: "high_tool_share",
        severity: "info",
        share: 0.54,
        requests: 1204,
        fingerprint: "high_tool_share:-:-",
        dismissed: false,
      },
    ],
    ...overrides,
  };
}

function renderCard(data?: ContextWaste, isAdmin = true): string {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: Infinity } },
  });
  if (data !== undefined) {
    client.setQueryData([...qk.contextWaste(168), "", "", ""], data);
  }
  return renderToStaticMarkup(
    createElement(
      ToastProvider,
      null,
      createElement(
        MemoryRouter,
        null,
        createElement(
          QueryClientProvider,
          { client },
          createElement(ContextEfficiencyCard, { isAdmin }),
        ),
      ),
    ),
  );
}

test("formatUsdEstimate formats zero, tiny, and standard dollar estimates cleanly", () => {
  assert.equal(formatUsdEstimate(0), "$0.00");
  assert.equal(formatUsdEstimate(-1), "$0.00");
  assert.equal(formatUsdEstimate(Number.NaN), "$0.00");
  assert.equal(formatUsdEstimate(0.0001), "<$0.001");
  assert.equal(formatUsdEstimate(0.0042), "$0.004");
  assert.equal(formatUsdEstimate(0.95), "$0.95");
  assert.equal(formatUsdEstimate(7.8), "$7.80");
});

test("buildContextHeadline handles missing, empty, and populated snapshots", () => {
  assert.deepEqual(buildContextHeadline(undefined), {
    requestsAndSessions: "—",
    toolShare: "—",
    avgContext: "—",
    unusedTokens: "—",
    wastedUsd: "—",
  });

  assert.deepEqual(buildContextHeadline(sampleWaste()), {
    requestsAndSessions: "1.2K reqs · 37 sessions",
    toolShare: "47.0%",
    avgContext: "61.2K tok",
    unusedTokens: "1.83M tok",
    wastedUsd: "cached ≈ $0.95 · uncached ≈ $7.80",
  });

  const empty = buildContextHeadline(
    sampleWaste({
      requests: 0,
      sessions: 0,
      avg_total_tokens: 0,
      tool_share_median: 0,
      unused_group_tokens: 0,
      est_wasted_usd_cached: 0,
      est_wasted_usd_uncached: 0,
    }),
  );
  assert.equal(empty.toolShare, "—");
  assert.equal(empty.avgContext, "—");
  assert.equal(empty.wastedUsd, "cached ≈ $0.00 · uncached ≈ $0.00");
});

test("describeFindings maps every finding kind to plain-English copy and actions", () => {
  const described = describeFindings(sampleWaste());
  assert.equal(described.length, 4);

  assert.equal(described[0]!.kind, "unused_group");
  assert.match(described[0]!.title, /MCP server linear was never called/);
  assert.match(
    described[0]!.detail,
    /MCP server linear adds 6\.4K tokens to every request \(412 requests, 12 sessions; cached ≈ \$0\.95 · uncached ≈ \$7\.80\) and was never called\. Remove it from this client's MCP config\./,
  );

  assert.equal(described[1]!.kind, "oversized_results");
  assert.match(described[1]!.title, /Context Mode is off/);
  assert.match(described[1]!.detail, /210 requests carried 512K tokens.*Context Mode is off/);
  assert.deepEqual(described[1]!.action, { label: "Open Compression →", to: "/compression" });

  assert.equal(described[2]!.kind, "heavy_group");
  assert.match(described[2]!.title, /MCP server github carries heavy tool schemas/);
  assert.match(described[2]!.detail, /7\.2K tokens per request across 900 requests/);

  assert.equal(described[3]!.kind, "high_tool_share");
  assert.match(described[3]!.title, /54\.0% of median context/);
  assert.match(described[3]!.detail, /1\.2K requests/);

  const oversizedOn = describeFinding({
    kind: "oversized_results",
    severity: "info",
    requests: 1,
    tokens: 12_000,
    context_mode: true,
  });
  assert.match(oversizedOn.title, /Oversized tool results remain \(12K tokens\)/);
  assert.match(oversizedOn.detail, /1 request carried 12K tokens.*Context Mode is on/);
  assert.deepEqual(oversizedOn.action, { label: "Tune Compression →", to: "/compression" });

  const nsKinds = new Map<string, ContextWasteToolGroup["kind"]>([["functions", "namespace"]]);
  const nsUnused = describeFinding(
    {
      kind: "unused_group",
      severity: "info",
      group: "functions",
      client: "codex",
      requests: 80,
      sessions: 6,
      tokens: 160_000,
      avg_tokens: 2_000,
      est_usd_cached: 0.05,
      est_usd_uncached: 0.4,
    },
    nsKinds,
  );
  assert.match(nsUnused.title, /Tool namespace functions was never called/);
  assert.match(nsUnused.detail, /Codex's tool config/);
});

test("sortToolGroups and buildClientRows order rows predictably", () => {
  const waste = sampleWaste();
  assert.equal(defaultSortDirection("name"), "asc");
  assert.equal(defaultSortDirection("avg_tokens"), "desc");

  assert.deepEqual(
    sortToolGroups(waste.tool_groups, "avg_tokens", "desc").map((g) => g.name),
    ["github", "linear", "builtin"],
  );
  assert.deepEqual(
    sortToolGroups(waste.tool_groups, "name", "asc").map((g) => g.name),
    ["builtin", "github", "linear"],
  );
  assert.deepEqual(
    sortToolGroups(waste.tool_groups, "calls", "asc").map((g) => g.name),
    ["linear", "github", "builtin"],
  );
  assert.deepEqual(
    sortToolGroups(waste.tool_groups, "est_usd_cached", "desc").map((g) => g.name),
    ["github", "linear", "builtin"],
  );

  const clients = buildClientRows(waste.by_client);
  assert.deepEqual(
    clients.map((c) => [c.label, c.requests, c.toolSharePercent]),
    [
      ["Claude Code", 900, 50],
      ["Codex", 304, 35],
    ],
  );
});

test("ContextEfficiencyCard renders disabled, empty, and populated states", () => {
  const disabledHtml = renderCard(
    sampleWaste({
      enabled: false,
      requests: 0,
      sessions: 0,
      tool_groups: [],
      by_client: [],
      findings: [],
    }),
  );
  assert.match(disabledHtml, /Context analytics is turned off/);
  assert.match(disabledHtml, /href="\/settings\/runtime"/);

  const emptyHtml = renderCard(
    sampleWaste({
      enabled: true,
      requests: 0,
      sessions: 0,
      tool_groups: [],
      by_client: [],
      findings: [],
    }),
  );
  assert.match(emptyHtml, /No context analytics yet for this range/);
  assert.match(emptyHtml, /appears automatically as chat, messages, and responses traffic flows/);

  const populatedHtml = renderCard(sampleWaste());
  assert.match(populatedHtml, /Context efficiency/);
  assert.match(populatedHtml, /cached ≈ \$0\.95 · uncached ≈ \$7\.80/);
  assert.match(populatedHtml, /Prompt caching cuts dollar cost/);
  assert.match(populatedHtml, /MCP server linear was never called/);
  assert.match(populatedHtml, /href="\/compression"/);
  assert.match(populatedHtml, />unused</);
  assert.match(populatedHtml, /Built-in tools/);
  assert.match(populatedHtml, /Claude Code/);
  assert.match(populatedHtml, /Codex/);
  assert.match(populatedHtml, /Dismiss/);

  const withDismissed = sampleWaste({
    findings: sampleWaste().findings.map((finding, index) =>
      index === 2 ? { ...finding, dismissed: true } : finding,
    ),
  });
  const partitioned = partitionWasteFindings(describeFindings(withDismissed));
  assert.equal(partitioned.active.length, 3);
  assert.equal(partitioned.dismissed.length, 1);

  const dismissedHtml = renderCard(withDismissed);
  assert.match(dismissedHtml, /Show 1 dismissed/);
  assert.doesNotMatch(dismissedHtml, /MCP server github carries heavy tool schemas/);

  const readerHtml = renderCard(withDismissed, false);
  assert.match(readerHtml, /Show 1 dismissed/);
  assert.doesNotMatch(readerHtml, />Dismiss</);
});
