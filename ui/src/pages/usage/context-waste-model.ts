import type {
  ContextToolGroupKind,
  ContextWaste,
  ContextWasteClient,
  ContextWasteFinding,
  ContextWasteFindingSeverity,
  ContextWasteToolGroup,
} from "../../lib/api";
import { compact, pct } from "../../lib/format";

export const CONTEXT_RANGES = [
  { id: "24", label: "24h", hours: 24 },
  { id: "168", label: "7d", hours: 168 },
  { id: "720", label: "30d", hours: 720 },
] as const;

export type ContextRangeId = (typeof CONTEXT_RANGES)[number]["id"];

export type ContextHeadline = {
  requestsAndSessions: string;
  toolShare: string;
  avgContext: string;
  unusedTokens: string;
  wastedUsd: string;
};

export type DescribedFinding = {
  key: string;
  fingerprint?: string;
  dismissed: boolean;
  kind: ContextWasteFinding["kind"];
  severity: ContextWasteFindingSeverity;
  title: string;
  detail: string;
  action?: { label: string; to: string };
};

export type ToolGroupSortKey =
  | "name"
  | "kind"
  | "requests"
  | "avg_tokens"
  | "calls"
  | "called_sessions"
  | "est_usd_cached";

export type SortDirection = "asc" | "desc";

export type ClientBreakdownRow = {
  id: string;
  label: string;
  requests: number;
  sessions: number;
  avgTotalTokens: number;
  toolSharePercent: number;
  unusedGroupTokens: number;
};

function plural(n: number, singular: string, pluralForm = `${singular}s`): string {
  return n === 1 ? singular : pluralForm;
}

export function formatUsdEstimate(dollars: number): string {
  if (!Number.isFinite(dollars) || dollars <= 0) return "$0.00";
  if (dollars < 0.0005) return "<$0.001";
  if (dollars < 0.01) return `$${dollars.toFixed(3)}`;
  return `$${dollars.toFixed(2)}`;
}

export function toolGroupLabel(name: string, kind?: ContextToolGroupKind): string {
  if (kind === "builtin" || name === "builtin") return "Built-in tools";
  return name;
}

export function toolGroupKindLabel(kind: ContextToolGroupKind): string {
  switch (kind) {
    case "mcp":
      return "MCP";
    case "namespace":
      return "Namespace";
    case "builtin":
      return "Built-in";
  }
}

export function clientLabel(client: string): string {
  switch (client) {
    case "claude-code":
      return "Claude Code";
    case "codex":
      return "Codex";
    case "opencode":
      return "OpenCode";
    case "omp":
      return "omp";
    case "cursor":
      return "Cursor";
    case "cline":
      return "Cline";
    case "other":
      return "Other";
    default:
      return client;
  }
}

function groupSubject(group: string, kind: ContextToolGroupKind | undefined): string {
  if (kind === "builtin" || group === "builtin") return "Built-in tools";
  if (kind === "namespace") return `Tool namespace ${group}`;
  return `MCP server ${group}`;
}

export function buildContextHeadline(data?: ContextWaste): ContextHeadline {
  if (!data) {
    return {
      requestsAndSessions: "—",
      toolShare: "—",
      avgContext: "—",
      unusedTokens: "—",
      wastedUsd: "—",
    };
  }
  return {
    requestsAndSessions: `${compact(data.requests)} ${plural(data.requests, "req")} · ${compact(data.sessions)} ${plural(data.sessions, "session")}`,
    toolShare: data.requests > 0 ? pct(data.tool_share_median * 100) : "—",
    avgContext: data.requests > 0 ? `${compact(data.avg_total_tokens)} tok` : "—",
    unusedTokens: `${compact(data.unused_group_tokens)} tok`,
    wastedUsd: `cached ≈ ${formatUsdEstimate(data.est_wasted_usd_cached)} · uncached ≈ ${formatUsdEstimate(data.est_wasted_usd_uncached)}`,
  };
}

export function describeFinding(
  finding: ContextWasteFinding,
  groupKinds?: ReadonlyMap<string, ContextToolGroupKind>,
): DescribedFinding {
  const fingerprint = finding.fingerprint;
  const dismissed = Boolean(finding.dismissed);
  switch (finding.kind) {
    case "unused_group": {
      const kind = groupKinds?.get(finding.group);
      const subject = groupSubject(finding.group, kind);
      const clientTarget = finding.client ? `${clientLabel(finding.client)}'s` : "this client's";
      const advice =
        kind === "builtin"
          ? `Trim unused built-in tools from ${clientTarget} config if not needed.`
          : kind === "namespace"
            ? `Disable this namespace in ${clientTarget} tool config if not needed.`
            : `Remove it from ${clientTarget} MCP config.`;
      return {
        key: fingerprint ?? `unused_group:${finding.group}:${finding.client ?? ""}`,
        fingerprint,
        dismissed,
        kind: finding.kind,
        severity: finding.severity,
        title: `${subject} was never called`,
        detail: `${subject} adds ${compact(finding.avg_tokens)} tokens to every request (${compact(finding.requests)} ${plural(finding.requests, "request")}, ${compact(finding.sessions)} ${plural(finding.sessions, "session")}; cached ≈ ${formatUsdEstimate(finding.est_usd_cached)} · uncached ≈ ${formatUsdEstimate(finding.est_usd_uncached)}) and was never called. ${advice}`,
      };
    }
    case "heavy_group": {
      const kind = groupKinds?.get(finding.group);
      const subject = groupSubject(finding.group, kind);
      return {
        key: fingerprint ?? `heavy_group:${finding.group}:${finding.client ?? ""}`,
        fingerprint,
        dismissed,
        kind: finding.kind,
        severity: finding.severity,
        title: `${subject} carries heavy tool schemas`,
        detail: `${subject} adds ${compact(finding.avg_tokens)} tokens per request across ${compact(finding.requests)} ${plural(finding.requests, "request")} (${compact(finding.sessions)} ${plural(finding.sessions, "session")}; cached ≈ ${formatUsdEstimate(finding.est_usd_cached)} · uncached ≈ ${formatUsdEstimate(finding.est_usd_uncached)}). Keep only the tools you use or trim verbose schemas.`,
      };
    }
    case "high_tool_share": {
      const shareText = pct(finding.share * 100);
      return {
        key: fingerprint ?? `high_tool_share:${finding.requests}`,
        fingerprint,
        dismissed,
        kind: finding.kind,
        severity: finding.severity,
        title: `Tool definitions take ${shareText} of median context`,
        detail: `Across ${compact(finding.requests)} ${plural(finding.requests, "request")}, tool schemas make up ${shareText} of the median prompt. Disable unused MCP servers or trim tool definitions to reclaim context-window space.`,
      };
    }
    case "oversized_results": {
      const tokens = compact(finding.tokens);
      const reqs = `${compact(finding.requests)} ${plural(finding.requests, "request")}`;
      return {
        key: fingerprint ?? `oversized_results:${finding.context_mode ? "on" : "off"}`,
        fingerprint,
        dismissed,
        kind: finding.kind,
        severity: finding.severity,
        title: finding.context_mode
          ? `Oversized tool results remain (${tokens} tokens)`
          : `Oversized tool results (${tokens} tokens) — Context Mode is off`,
        detail: finding.context_mode
          ? `${reqs} carried ${tokens} tokens of tool results over 8 KB. Context Mode is on; consider a stricter level on Compression to trim more.`
          : `${reqs} carried ${tokens} tokens of tool results over 8 KB. Context Mode is off — turn it on in Compression to trim oversized tool output.`,
        action: {
          label: finding.context_mode ? "Tune Compression →" : "Open Compression →",
          to: "/compression",
        },
      };
    }
  }
}

export function describeFindings(data: ContextWaste): DescribedFinding[] {
  const groupKinds = new Map(data.tool_groups.map((group) => [group.name, group.kind]));
  return data.findings.map((finding) => describeFinding(finding, groupKinds));
}

export function partitionWasteFindings(findings: ReadonlyArray<DescribedFinding>): {
  active: DescribedFinding[];
  dismissed: DescribedFinding[];
} {
  const active: DescribedFinding[] = [];
  const dismissed: DescribedFinding[] = [];
  for (const finding of findings) {
    if (finding.dismissed) dismissed.push(finding);
    else active.push(finding);
  }
  return { active, dismissed };
}

export function defaultSortDirection(key: ToolGroupSortKey): SortDirection {
  return key === "name" || key === "kind" ? "asc" : "desc";
}

export function sortToolGroups(
  groups: ReadonlyArray<ContextWasteToolGroup>,
  sortBy: ToolGroupSortKey,
  direction: SortDirection,
): ContextWasteToolGroup[] {
  const factor = direction === "asc" ? 1 : -1;
  return [...groups].sort((a, b) => {
    let cmp = 0;
    switch (sortBy) {
      case "name":
        cmp = toolGroupLabel(a.name, a.kind).localeCompare(toolGroupLabel(b.name, b.kind));
        break;
      case "kind":
        cmp = a.kind.localeCompare(b.kind);
        break;
      case "requests":
        cmp = a.requests - b.requests;
        break;
      case "avg_tokens":
        cmp = a.avg_tokens - b.avg_tokens;
        break;
      case "calls":
        cmp = a.calls - b.calls;
        break;
      case "called_sessions":
        cmp = a.called_sessions - b.called_sessions;
        break;
      case "est_usd_cached":
        cmp = a.est_usd_cached - b.est_usd_cached || a.est_usd_uncached - b.est_usd_uncached;
        break;
    }
    if (cmp !== 0) return cmp * factor;
    return b.total_tokens - a.total_tokens || a.name.localeCompare(b.name);
  });
}

export function buildClientRows(clients: ReadonlyArray<ContextWasteClient>): ClientBreakdownRow[] {
  return [...clients]
    .map((row) => ({
      id: row.client,
      label: clientLabel(row.client),
      requests: row.requests,
      sessions: row.sessions,
      avgTotalTokens: row.avg_total_tokens,
      toolSharePercent: row.tool_share_median * 100,
      unusedGroupTokens: row.unused_group_tokens,
    }))
    .sort((a, b) => b.requests - a.requests || a.label.localeCompare(b.label));
}
