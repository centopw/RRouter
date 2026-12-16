import type { RequestAnatomy } from "./queries";
import { compact } from "./format";

export type ContextSliceKey = "system" | "tools" | "user" | "assistant" | "tool" | "other";

export type ContextSlice = {
  key: ContextSliceKey;
  label: string;
  tokens: number;
  share: number;
  color: string;
};

export type ContextTool = { name: string; tokens: number; share: number };

export type ContextToolGroup = {
  name: string;
  label: string;
  count: number;
  bytes: number;
  tokens: number;
  share: number;
  calls: number | null;
  top: ContextTool[];
};

export type ContextModel = {
  totalTokens: number;
  totalBytes: number;
  slices: ContextSlice[];
  toolGroups: ContextToolGroup[];
  toolShare: number;
  toolsLargest: boolean;
  window: { tokens: number; percent: number } | null;
  estimate: number;
  actual: { input: number; cached: number | null } | null;
};

export const CONTEXT_COLORS: Record<ContextSliceKey, string> = {
  system: "var(--color-series-1)",
  tools: "var(--color-series-2)",
  user: "var(--color-series-3)",
  assistant: "var(--color-series-4)",
  tool: "var(--color-series-5)",
  other: "var(--color-series-6)",
};

function share(tokens: number, total: number): number {
  if (total <= 0) return 0;
  return Math.max(0, Math.min(100, (tokens / total) * 100));
}

function groupLabel(name: string): string {
  if (name === "builtin") return "Built-in tools";
  if (name === "unknown") return "Unknown source";
  return name;
}

export function contextModel(
  anatomy: RequestAnatomy,
  options: {
    contextWindow?: number | null;
    inputTokens?: number | null;
    cachedTokens?: number | null;
  } = {},
): ContextModel {
  const totalTokens = Math.max(0, anatomy.total.tokens);
  const byRole = anatomy.messages.by_role;
  const systemTokens = Math.max(0, anatomy.system.tokens);
  const toolTokens = Math.max(0, anatomy.tools.tokens);
  const userTokens = Math.max(0, byRole.user.tokens);
  const assistantTokens = Math.max(0, byRole.assistant.tokens);
  const toolResultTokens = Math.max(0, byRole.tool.tokens);
  const accounted = systemTokens + toolTokens + userTokens + assistantTokens + toolResultTokens;
  const otherTokens = Math.max(0, totalTokens - accounted);

  const raw: Array<{ key: ContextSliceKey; label: string; tokens: number }> = [
    { key: "system", label: "System & instructions", tokens: systemTokens },
    { key: "tools", label: "Tool definitions", tokens: toolTokens },
    { key: "user", label: "User messages", tokens: userTokens },
    { key: "assistant", label: "Assistant messages", tokens: assistantTokens },
    { key: "tool", label: "Tool results", tokens: toolResultTokens },
    { key: "other", label: "Other", tokens: otherTokens },
  ];
  const slices: ContextSlice[] = raw
    .filter((slice) => slice.tokens > 0)
    .map((slice) => ({
      ...slice,
      share: share(slice.tokens, totalTokens),
      color: CONTEXT_COLORS[slice.key],
    }));

  const callGroups = anatomy.tool_calls.groups;
  const callsByGroup = callGroups
    ? new Map(callGroups.map((group) => [group.name, group.count]))
    : null;

  const toolGroups: ContextToolGroup[] = [...anatomy.tools.groups]
    .map((group) => ({
      name: group.name,
      label: groupLabel(group.name),
      count: group.count,
      bytes: group.bytes,
      tokens: group.tokens,
      share: share(group.tokens, totalTokens),
      calls: callsByGroup ? (callsByGroup.get(group.name) ?? 0) : null,
      top: (group.top ?? []).map((tool) => ({
        name: tool.name,
        tokens: tool.tokens,
        share: share(tool.tokens, totalTokens),
      })),
    }))
    .sort((a, b) => b.tokens - a.tokens || a.name.localeCompare(b.name));

  const largest = Math.max(
    systemTokens,
    toolTokens,
    userTokens,
    assistantTokens,
    toolResultTokens,
    otherTokens,
  );
  const toolsLargest = toolTokens > 0 && toolTokens === largest;

  const windowTokens = options.contextWindow ?? null;
  const window =
    windowTokens !== null && windowTokens > 0 && totalTokens > 0
      ? { tokens: windowTokens, percent: share(totalTokens, windowTokens) }
      : null;

  const input = options.inputTokens ?? null;
  const actual =
    input !== null && input > 0
      ? { input, cached: options.cachedTokens ?? null }
      : null;

  return {
    totalTokens,
    totalBytes: anatomy.total.bytes,
    slices,
    toolGroups,
    toolShare: share(toolTokens, totalTokens),
    toolsLargest,
    window,
    estimate: totalTokens,
    actual,
  };
}

export function tokensLabel(tokens: number): string {
  return `${compact(tokens)} tok`;
}

export function shareLabel(percent: number): string {
  return `${percent.toFixed(percent >= 10 ? 0 : 1)}%`;
}

export function callsLabel(calls: number | null): string {
  if (calls === null) return "—";
  return calls === 1 ? "1 call" : `${compact(calls)} calls`;
}
