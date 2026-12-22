import type { UsageSummaryRow } from "../../lib/api";

export type FlowNode = { label: string; requests: number; color: string };
export type FlowLink = { source: number; target: number; requests: number };
export type RequestFlow = { total: number; sources: FlowNode[]; targets: FlowNode[]; links: FlowLink[] };

const MAX_SOURCES = 3;
const MAX_TARGETS = 4;
const GREY = "var(--color-series-6)";

function ranked(rows: ReadonlyArray<UsageSummaryRow>, key: "provider" | "model"): string[] {
  const totals = new Map<string, number>();
  for (const row of rows) totals.set(row[key], (totals.get(row[key]) ?? 0) + row.requests);
  return [...totals].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([name]) => name);
}

function topWithRest(names: string[], max: number): string[] {
  return names.length === max + 1 ? names : names.slice(0, max);
}

export function buildRequestFlow(
  rows: ReadonlyArray<UsageSummaryRow>,
  providerLabel: (provider: string) => string,
  modelLabel: (model: string) => string,
): RequestFlow {
  const counted = rows.filter((row) => row.requests > 0);
  const routed = counted.filter((row) => row.provider.trim() !== "");
  const providers = topWithRest(ranked(routed, "provider"), MAX_SOURCES);
  const models = topWithRest(ranked(routed, "model"), MAX_TARGETS);
  const sourceLabels = [...providers.map(providerLabel), "Other providers", "Never routed"];
  const targetLabels = [...models.map(modelLabel), "Other models"];
  const weights = new Map<string, number>();
  for (const row of counted) {
    const known = providers.indexOf(row.provider);
    const source = row.provider.trim() === "" ? providers.length + 1 : known < 0 ? providers.length : known;
    const model = models.indexOf(row.model);
    const key = `${source}:${model < 0 ? models.length : model}`;
    weights.set(key, (weights.get(key) ?? 0) + row.requests);
  }
  const links = [...weights]
    .map(([key, requests]) => {
      const [source, target] = key.split(":").map(Number);
      return { source: source!, target: target!, requests };
    })
    .sort((a, b) => a.source - b.source || a.target - b.target);
  const sum = (side: "source" | "target", index: number) =>
    links.reduce((total, link) => (link[side] === index ? total + link.requests : total), 0);
  return {
    total: counted.reduce((total, row) => total + row.requests, 0),
    sources: sourceLabels.map((label, index) => ({
      label,
      requests: sum("source", index),
      color: index < providers.length && index < MAX_SOURCES ? `var(--color-series-${index + 1})` : GREY,
    })),
    targets: targetLabels.map((label, index) => ({ label, requests: sum("target", index), color: GREY })),
    links,
  };
}
