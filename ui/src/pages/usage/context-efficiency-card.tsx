import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import {
  CaretDown,
  CaretUp,
} from "@phosphor-icons/react";
import { useToast } from "../../components/toast";
import {
  Badge,
  ErrorNote,
  Segmented,
  cx,
} from "../../components/ui";
import { KpiTile } from "../../components/molecules/KpiTile";
import { Tile, TileGrid } from "../../components/molecules/Tile";
import { FindingList, type FindingItem } from "./finding-list";
import { compact, pct } from "../../lib/format";
import { useContextWaste, useDismissDoctorFinding } from "../../lib/queries";
import {
  CONTEXT_RANGES,
  buildClientRows,
  defaultSortDirection,
  describeFindings,
  formatUsdEstimate,
  partitionWasteFindings,
  sortToolGroups,
  toolGroupKindLabel,
  toolGroupLabel,
  type ContextRangeId,
  type DescribedFinding,
  type SortDirection,
  type ToolGroupSortKey,
} from "./context-waste-model";

const TOOL_GROUP_COLUMNS: ReadonlyArray<{
  key: ToolGroupSortKey;
  label: string;
  align: "left" | "right";
}> = [
  { key: "name", label: "Group", align: "left" },
  { key: "kind", label: "Kind", align: "left" },
  { key: "requests", label: "Requests", align: "right" },
  { key: "avg_tokens", label: "Tokens a request", align: "right" },
  { key: "calls", label: "Calls", align: "right" },
  { key: "called_sessions", label: "Sessions", align: "right" },
  { key: "est_usd_cached", label: "Cost, cached / not", align: "right" },
];

function findingItem(finding: DescribedFinding): FindingItem {
  return {
    id: finding.key,
    title: finding.title,
    warn: finding.severity === "warn",
    body: finding.detail,
    fingerprint: finding.fingerprint,
    action: finding.action ? (
      <Link to={finding.action.to} className="mt-1 inline-block text-small font-semibold text-accent-text">
        {finding.action.label}
      </Link>
    ) : undefined,
  };
}

export function ContextEfficiencyCard({
  teamId,
  isAdmin = true,
}: {
  teamId?: string;
  isAdmin?: boolean;
}) {
  const toast = useToast();
  const [range, setRange] = useState<ContextRangeId>("168");
  const [sortBy, setSortBy] = useState<ToolGroupSortKey>("avg_tokens");
  const [sortDir, setSortDir] = useState<SortDirection>("desc");
  const [pendingFingerprint, setPendingFingerprint] = useState<string | null>(null);

  const selectedRange = CONTEXT_RANGES.find((option) => option.id === range) ?? CONTEXT_RANGES[1];
  const query = useContextWaste(selectedRange.hours, teamId);
  const dismissFinding = useDismissDoctorFinding();
  const data = query.data;

  const { active: activeFindings, dismissed: dismissedFindings } = useMemo(
    () => (data ? partitionWasteFindings(describeFindings(data)) : { active: [], dismissed: [] }),
    [data],
  );
  const sortedGroups = useMemo(
    () => (data ? sortToolGroups(data.tool_groups, sortBy, sortDir) : []),
    [data, sortBy, sortDir],
  );
  const clientRows = useMemo(() => (data ? buildClientRows(data.by_client) : []), [data]);

  const toggleSort = (key: ToolGroupSortKey) => {
    if (sortBy === key) {
      setSortDir((prev) => (prev === "asc" ? "desc" : "asc"));
    } else {
      setSortBy(key);
      setSortDir(defaultSortDirection(key));
    }
  };

  const handleToggleDismiss = (fingerprint: string, nextDismissed: boolean) => {
    setPendingFingerprint(fingerprint);
    dismissFinding.mutate(
      { fingerprint, dismissed: nextDismissed },
      {
        onError: (cause) => {
          toast.error(
            nextDismissed ? "Could not dismiss finding" : "Could not restore finding",
            cause instanceof Error ? cause.message : String(cause),
          );
        },
        onSettled: () => {
          setPendingFingerprint((current) => (current === fingerprint ? null : current));
        },
      },
    );
  };

  return (
    <>
      <div className="mb-2.5 flex flex-wrap items-center justify-between gap-3 px-1">
        <h2 className="text-heading font-semibold">What fills the context</h2>
        <Segmented
          options={CONTEXT_RANGES.map((option) => ({ id: option.id, label: option.label }))}
          value={range}
          onChange={setRange}
          ariaLabel="Context efficiency time range"
        />
      </div>
      {query.isError ? (
        <ErrorNote
          title="Could not load context use"
          error={query.error}
          onRetry={() => void query.refetch()}
        />
      ) : query.isPending || !data ? (
        <Tile><p role="status" className="text-body text-muted">Reading context use…</p></Tile>
      ) : !data.enabled ? (
        <Tile title="Context measurements are off">
          <p className="max-w-[66ch] text-body text-muted">
            Turn them on to see how much of each request goes to tool definitions, unused tools and long tool
            results. Message text is never stored.
          </p>
          <Link to="/settings/runtime" className="mt-2 text-body font-semibold text-accent-text">Open Runtime settings</Link>
        </Tile>
      ) : data.requests === 0 ? (
        <Tile title="Nothing measured yet">
          <p className="text-body text-muted">Numbers appear here after the next requests through the gateway.</p>
        </Tile>
      ) : (
        <TileGrid>
          <KpiTile className="col-span-6 min-[1180px]:col-span-3" value={compact(data.avg_total_tokens)} label="Tokens in an average request" detail={`${compact(data.requests)} requests, ${compact(data.sessions)} ${data.sessions === 1 ? "session" : "sessions"}`} />
          <KpiTile className="col-span-6 min-[1180px]:col-span-3" value={pct(data.tool_share_median * 100)} label="Spent on tool definitions" detail="In a typical request" />
          <KpiTile className="col-span-6 min-[1180px]:col-span-3" value={compact(data.unused_group_tokens)} label="Tokens for unused tools" detail="Sent but never called" />
          <KpiTile className="col-span-6 min-[1180px]:col-span-3" value={formatUsdEstimate(data.est_wasted_usd_uncached)} label="Estimated waste" detail={`${formatUsdEstimate(data.est_wasted_usd_cached)} with prompt caching`} />

          {activeFindings.length > 0 || dismissedFindings.length > 0 ? (
            <Tile title="Worth looking at">
              <FindingList
                active={activeFindings.map(findingItem)}
                dismissed={dismissedFindings.map(findingItem)}
                empty=""
                pendingFingerprint={pendingFingerprint}
                canDismiss={isAdmin}
                onToggleDismiss={handleToggleDismiss}
              />
            </Tile>
          ) : null}

          {sortedGroups.length > 0 ? (
            <Tile flush title="Tools sent with requests" aside={sortedGroups.length === 1 ? "1 group" : `${sortedGroups.length} groups`}>
                <div className="overflow-x-auto pb-3">
                  <table className="w-full min-w-[720px] border-collapse text-small">
                    <caption className="sr-only">
                      Declared tool groups sorted by token usage and calls
                    </caption>
                    <thead>
                      <tr>
                        {TOOL_GROUP_COLUMNS.map((col) => {
                          const active = sortBy === col.key;
                          const ariaSort = active
                            ? sortDir === "asc"
                              ? "ascending"
                              : "descending"
                            : "none";
                          return (
                            <th
                              key={col.key}
                              scope="col"
                              aria-sort={ariaSort}
                              className={cx(
                                "px-4 py-2.5 text-small font-medium text-muted",
                                col.align === "right" ? "text-right" : "text-left",
                              )}
                            >
                              <button
                                type="button"
                                onClick={() => toggleSort(col.key)}
                                className={cx(
                                  "inline-flex items-center gap-1 transition-colors hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
                                  active && "text-fg",
                                )}
                              >
                                <span>{col.label}</span>
                                {active ? (
                                  sortDir === "asc" ? (
                                    <CaretUp size={11} aria-hidden />
                                  ) : (
                                    <CaretDown size={11} aria-hidden />
                                  )
                                ) : null}
                              </button>
                            </th>
                          );
                        })}
                      </tr>
                    </thead>
                    <tbody>
                      {sortedGroups.map((group) => (
                        <tr
                          key={`${group.kind}:${group.name}`}
                          className="transition-colors hover:bg-[var(--color-row-hover)]"
                        >
                          <th scope="row" className="px-4 py-2.5 text-left font-normal">
                            <div className="flex items-center gap-2">
                              <span className="font-mono text-small font-medium text-fg">
                                {toolGroupLabel(group.name, group.kind)}
                              </span>
                              {group.unused ? <Badge tone="warn">Never used</Badge> : null}
                            </div>
                          </th>
                          <td className="px-4 py-2.5 text-body text-muted">
                            {toolGroupKindLabel(group.kind)}
                          </td>
                          <td className="px-4 py-2.5 text-right text-body text-fg tnum">
                            {compact(group.requests)}
                          </td>
                          <td className="px-4 py-2.5 text-right text-body text-fg tnum">
                            {compact(group.avg_tokens)}
                          </td>
                          <td
                            className={cx(
                              "px-4 py-2.5 text-right text-body tnum",
                              group.calls > 0 ? "text-fg" : "text-muted",
                            )}
                          >
                            {compact(group.calls)}
                          </td>
                          <td
                            className={cx(
                              "px-4 py-2.5 text-right text-body tnum",
                              group.called_sessions > 0 ? "text-fg" : "text-muted",
                            )}
                          >
                            {compact(group.called_sessions)}
                          </td>
                          <td className="px-4 py-2.5 text-right text-body text-fg tnum">
                            <span>{formatUsdEstimate(group.est_usd_cached)}</span>
                            <span className="text-muted">
                              {" / "}
                              {formatUsdEstimate(group.est_usd_uncached)}
                            </span>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
            </Tile>
          ) : null}

          {clientRows.length > 0 ? (
            <Tile flush title="By client">
                <div className="overflow-x-auto pb-3">
                  <table className="w-full min-w-[520px] border-collapse text-small">
                    <caption className="sr-only">
                      Context efficiency breakdown by client
                    </caption>
                    <thead>
                      <tr className="text-small text-muted">
                        <th scope="col" className="px-4 py-2.5 text-left font-medium">Client</th>
                        <th scope="col" className="px-4 py-2.5 text-right font-medium">Requests</th>
                        <th scope="col" className="px-4 py-2.5 text-right font-medium">Sessions</th>
                        <th scope="col" className="px-4 py-2.5 text-right font-medium">Tokens a request</th>
                        <th scope="col" className="px-4 py-2.5 text-right font-medium">On tools</th>
                        <th scope="col" className="px-4 py-2.5 text-right font-medium">Unused tool tokens</th>
                      </tr>
                    </thead>
                    <tbody>
                      {clientRows.map((client) => (
                        <tr
                          key={client.id}
                          className="transition-colors hover:bg-[var(--color-row-hover)]"
                        >
                          <th scope="row" className="px-4 py-2.5 text-left text-body font-medium text-fg">
                            {client.label}
                          </th>
                          <td className="px-4 py-2.5 text-right text-body text-fg tnum">
                            {compact(client.requests)}
                          </td>
                          <td className="px-4 py-2.5 text-right text-body text-muted tnum">
                            {compact(client.sessions)}
                          </td>
                          <td className="px-4 py-2.5 text-right text-body text-fg tnum">
                            {compact(client.avgTotalTokens)}
                          </td>
                          <td className="px-4 py-2.5 text-right text-body text-fg tnum">
                            {pct(client.toolSharePercent)}
                          </td>
                          <td className="px-4 py-2.5 text-right text-body text-muted tnum">
                            {compact(client.unusedGroupTokens)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
            </Tile>
          ) : null}
        </TileGrid>
      )}
    </>
  );
}
