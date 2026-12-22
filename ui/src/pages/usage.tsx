import { useCallback, useEffect, useMemo, useState } from "react";
import { CaretRight } from "@phosphor-icons/react";
import { QueryContent } from "../components/query-content";
import { StatTile, TileGrid } from "../components/molecules/Tile";
import { BleedArea } from "../components/charts";
import { Button, Card, ErrorNote, PageHeader, Segmented, cx } from "../components/ui";
import { RANGES, bucketLabel, rangeOf, windowStarts, type RangeId } from "../lib/activity";
import { pct, usdDisplay } from "../lib/format";
import { useUrlFilterState } from "../lib/url-state";
import {
  useAccountQuotas,
  useAccountSubscriptions,
  useConnections,
  useIsAdmin,
  useModelProviders,
  useUsageByModel,
} from "../lib/queries";
import {
  addTotals,
  buildAccountNodes,
  buildProviderNodes,
  emptyTotals,
  mergeKnownAccounts,
  withQuotaShells,
  type ProviderNode,
} from "./usage/aggregate";
import { buildBoardAccounts, resolveProviderDisplay } from "./usage/board-model";
import { CapacityHero } from "./usage/capacity-hero";
import { useCapacity } from "./usage/use-capacity";
import { BusyHoursTile, FlowTile, NextToRunOutTile, SavedTokensTile, TokenHistoryTile } from "./usage/tiles";
import { trackedQuotaAccounts } from "./usage/overview-model";
import { TrackedProvidersTable } from "./usage/overview-panels";
import { worstQuotaPercent } from "./usage/quota";
import { useUsageSummaryWithUnrouted } from "./usage/summary-query";
import { UsageTable, type AccountInfo } from "./usage/table";
import { OverviewRequestLog } from "./usage/request-log-card";
import { UnroutedDisclosure } from "./usage/unrouted";
import { buildUnroutedSummary } from "./usage/unrouted-model";

const DEFAULT_RANGE: RangeId = "7d";

const RANGE_LABELS: Record<RangeId, string> = {
  "1h": "1 hour",
  "24h": "24 hours",
  "7d": "7 days",
  "30d": "30 days",
};

export default function UsagePage() {
  const isAdmin = useIsAdmin();
  const {
    values,
    setFilter,
    searchDraft,
    setSearchDraft,
    appliedSearch,
  } = useUrlFilterState({
    defaults: { range: DEFAULT_RANGE, provider: "", q: "" },
    searchKey: "q",
    sanitize: {
      range: (raw) => (RANGES.some((item) => item.id === raw) ? (raw as RangeId) : DEFAULT_RANGE),
    },
  });
  const range = rangeOf(values.range as RangeId);
  const providerFilter = values.provider;

  const summary = useUsageSummaryWithUnrouted(range.hours);
  const summaryRows = summary.data?.rows;
  const trendQuery = useUsageByModel(range.hours, range.bucket);
  const connections = useConnections();
  const modelProviders = useModelProviders();
  const quotas = useAccountQuotas(isAdmin);
  const subscriptions = useAccountSubscriptions(isAdmin);

  const quotaLoaded = isAdmin && quotas.isSuccess && subscriptions.isSuccess;
  const quotaError = isAdmin && (quotas.isError || subscriptions.isError);

  const [expandedCharts, setExpandedCharts] = useState<Set<string>>(() => new Set());
  const [expandedProviders, setExpandedProviders] = useState<Set<string>>(() => new Set());
  const [expandedAccounts, setExpandedAccounts] = useState<Set<string>>(() => new Set());
  const [breakdownOpen, setBreakdownOpen] = useState(false);
  const [accountsOpen, setAccountsOpen] = useState(false);
  const capacity = useCapacity();

  useEffect(() => {
    if (!providerFilter) return;
    setBreakdownOpen(true);
    setExpandedProviders((prev) =>
      prev.has(providerFilter) ? prev : new Set(prev).add(providerFilter),
    );
  }, [providerFilter]);

  const providerDisplayMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const provider of modelProviders.data ?? []) {
      if (provider.display.trim()) map.set(provider.id, provider.display.trim());
    }
    return map;
  }, [modelProviders.data]);

  const providersWithQuota = useMemo(() => {
    const inactive = new Set(
      (connections.data ?? []).filter((c) => !c.is_active).map((c) => c.id),
    );
    const subscriptionById = new Map(
      (subscriptions.data ?? []).map((row) => [row.connection_id, row]),
    );
    const out = new Set<string>();
    for (const quota of quotas.data ?? []) {
      if (!quota.is_active || inactive.has(quota.connection_id)) continue;
      if (worstQuotaPercent(quota, subscriptionById.get(quota.connection_id)) !== null) {
        out.add(quota.provider);
      }
    }
    for (const subscription of subscriptions.data ?? []) {
      if (inactive.has(subscription.connection_id)) continue;
      if (worstQuotaPercent(undefined, subscription) !== null) out.add(subscription.provider);
    }
    return out;
  }, [connections.data, quotas.data, subscriptions.data]);

  const allProviders = useMemo(
    () => withQuotaShells(buildProviderNodes(summaryRows ?? []), providersWithQuota),
    [summaryRows, providersWithQuota],
  );

  const providers = useMemo<ProviderNode[]>(() => {
    if (!providerFilter) return allProviders;
    const match = allProviders.filter((node) => node.provider === providerFilter);
    return match.length > 0
      ? match
      : [{ provider: providerFilter, totals: emptyTotals(), models: [] }];
  }, [allProviders, providerFilter]);

  const totals = useMemo(
    () => providers.reduce((acc, node) => addTotals(acc, node.totals), emptyTotals()),
    [providers],
  );

  const snapshotNow = useMemo(
    () => Date.now(),
    [
      summary.dataUpdatedAt,
      subscriptions.dataUpdatedAt,
      quotas.dataUpdatedAt,
      connections.dataUpdatedAt,
      trendQuery.dataUpdatedAt,
    ],
  );

  const boardAccounts = useMemo(
    () =>
      buildBoardAccounts({
        connections: connections.data ?? [],
        subscriptions: subscriptions.data ?? [],
        quotas: quotas.data ?? [],
        summaryRows: summaryRows ?? [],
        providerDisplayMap,
        providerFilter,
        isAdmin,
        quotaLoaded,
        quotaError,
        now: snapshotNow,
      }),
    [
      connections.data,
      subscriptions.data,
      quotas.data,
      summaryRows,
      providerDisplayMap,
      providerFilter,
      isAdmin,
      quotaLoaded,
      quotaError,
      snapshotNow,
    ],
  );

  const trackedAccounts = useMemo(() => trackedQuotaAccounts(boardAccounts), [boardAccounts]);

  const filteredTrendBuckets = useMemo(() => {
    const rows = trendQuery.data ?? [];
    if (!providerFilter) return rows;
    return rows.filter((row) => row.provider === providerFilter);
  }, [trendQuery.data, providerFilter]);

  const trend = useMemo(() => {
    const now = Math.floor(snapshotNow / 1000);
    return windowStarts(range, now).map((start) => {
      const rows = filteredTrendBuckets.filter((row) => row.start === start);
      return {
        label: bucketLabel(start, range.seconds, now),
        costMicros: rows.reduce((sum, row) => sum + row.cost_micros, 0),
        errors: rows.reduce((sum, row) => sum + row.errors, 0),
        requests: rows.reduce((sum, row) => sum + row.requests, 0),
      };
    });
  }, [filteredTrendBuckets, range, snapshotNow]);

  const flowRows = useMemo(
    () => (summaryRows ?? []).filter((row) => !providerFilter || row.provider === providerFilter),
    [summaryRows, providerFilter],
  );

  const shownCapacity = providerFilter
    ? capacity.providers.filter(({ provider }) => provider === providerFilter)
    : capacity.providers;

  const retryQuotas = () => {
    void quotas.refetch();
    void subscriptions.refetch();
  };

  const unroutedSummary = useMemo(
    () =>
      buildUnroutedSummary({
        summaryRows: summaryRows ?? [],
        breakdown: summary.data?.unrouted ?? null,
      }),
    [summaryRows, summary.data?.unrouted],
  );

  const accountsByProvider = useMemo(() => {
    const known = new Map<string, string>();
    for (const connection of connections.data ?? []) known.set(connection.id, connection.provider);
    for (const quota of quotas.data ?? []) {
      if (!known.has(quota.connection_id)) known.set(quota.connection_id, quota.provider);
    }
    for (const subscription of subscriptions.data ?? []) {
      if (!known.has(subscription.connection_id)) {
        known.set(subscription.connection_id, subscription.provider);
      }
    }
    return mergeKnownAccounts(
      buildAccountNodes(summaryRows ?? []),
      [...known].map(([id, provider]) => ({ id, provider })),
    );
  }, [connections.data, quotas.data, subscriptions.data, summaryRows]);

  const accountInfo = useMemo(() => {
    const info = new Map<string, AccountInfo>();
    for (const quota of quotas.data ?? []) {
      info.set(quota.connection_id, {
        name: quota.name,
        email: null,
        isActive: quota.is_active,
      });
    }
    for (const subscription of subscriptions.data ?? []) {
      const prior = info.get(subscription.connection_id);
      info.set(subscription.connection_id, {
        name: subscription.name ?? prior?.name ?? null,
        email: prior?.email ?? null,
        isActive: prior?.isActive ?? null,
      });
    }
    for (const connection of connections.data ?? []) {
      info.set(connection.id, {
        name: connection.name,
        email: connection.email,
        isActive: connection.is_active,
      });
    }
    return info;
  }, [connections.data, quotas.data, subscriptions.data]);

  const quotaByConnection = useMemo(
    () => new Map((quotas.data ?? []).map((row) => [row.connection_id, row])),
    [quotas.data],
  );
  const subscriptionByConnection = useMemo(
    () => new Map((subscriptions.data ?? []).map((row) => [row.connection_id, row])),
    [subscriptions.data],
  );

  const handleToggleChart = useCallback((key: string) => {
    setExpandedCharts((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  const handleToggleProvider = useCallback((provider: string) => {
    setExpandedProviders((prev) => {
      const next = new Set(prev);
      if (next.has(provider)) next.delete(provider);
      else next.add(provider);
      return next;
    });
  }, []);

  const handleToggleAccount = useCallback((key: string) => {
    setExpandedAccounts((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  const filteredProviderLabel = providerFilter
    ? resolveProviderDisplay(providerFilter, providerDisplayMap).label
    : "";

  const emptyText = providerFilter
    ? `No usage for ${filteredProviderLabel} in the last ${RANGE_LABELS[range.id]}.`
    : `No requests in the last ${RANGE_LABELS[range.id]}.`;

  return (
    <div className="flex flex-col gap-2.5">
      <PageHeader
        title="Usage"
        actions={
          <Segmented
            options={RANGES.map((item) => ({ id: item.id, label: RANGE_LABELS[item.id] }))}
            value={range.id}
            onChange={(id) => setFilter("range", id, { replace: true })}
            ariaLabel="Usage range"
          />
        }
      />

      {providerFilter ? (
        <div>
          <Button
            variant="quiet"
            onClick={() => setFilter("provider", null)}
            ariaLabel={`Clear the ${filteredProviderLabel} filter`}
          >
            Only {filteredProviderLabel} <span aria-hidden>×</span>
          </Button>
        </div>
      ) : null}

      <QueryContent query={summary} label="usage totals">
        <TileGrid>
          <CapacityHero
            providers={shownCapacity}
            knowledge={capacity.knowledge}
            now={capacity.now}
            onRetry={retryQuotas}
          />
          <StatTile value={usdDisplay(totals.costMicros)} label={`spent in ${RANGE_LABELS[range.id]}`}>
            <BleedArea
              color="var(--color-pos-fill)"
              label="Spend over time"
              points={trend.map(({ label, costMicros }) => ({ value: costMicros, tip: `${label}\n${usdDisplay(costMicros)}` }))}
            />
          </StatTile>
          <StatTile
            value={totals.requests > 0 ? pct((totals.errors / totals.requests) * 100) : "0%"}
            label="of requests failed"
          >
            <BleedArea
              color="var(--tile-coral)"
              label="Failed requests over time"
              points={trend.map(({ label, errors, requests }) => ({
                value: errors,
                tip: `${label}\n${errors.toLocaleString()} of ${requests.toLocaleString()} failed`,
              }))}
            />
          </StatTile>
          <FlowTile rows={flowRows} labels={providerDisplayMap} wide={trackedAccounts.length === 0} />
          <NextToRunOutTile
            providers={shownCapacity}
            now={capacity.now}
            open={accountsOpen}
            onToggle={() => setAccountsOpen(!accountsOpen)}
          />
          {accountsOpen ? (
            <div id="accounts" className="col-span-12 min-w-0 scroll-mt-4">
              <TrackedProvidersTable
                accounts={trackedAccounts}
                rangeLabel={range.id}
                isAdmin={isAdmin}
                quotaLoaded={quotaLoaded}
                quotaError={quotaError}
                retryQuotas={retryQuotas}
                expandedCharts={expandedCharts}
                onToggleChart={handleToggleChart}
                now={snapshotNow}
              />
            </div>
          ) : null}
          {providerFilter ? null : (
            <>
              <TokenHistoryTile />
              <BusyHoursTile />
              <SavedTokensTile hours={range.hours} rangeLabel={RANGE_LABELS[range.id]} />
            </>
          )}
        </TileGrid>
      </QueryContent>

      {trendQuery.isError ? (
        <ErrorNote title="Could not load usage over time" error={trendQuery.error} onRetry={() => void trendQuery.refetch()} />
      ) : null}

      <div id="requests" className="scroll-mt-4">
        <OverviewRequestLog
          hours={range.hours}
          rangeLabel={range.id}
          providerFilter={providerFilter}
          query={appliedSearch}
          searchDraft={searchDraft}
          onSearch={setSearchDraft}
          onWidenRange={() => setFilter("range", "30d")}
        />
      </div>

      {summary.isSuccess && <div className="flex flex-col gap-2.5">
        {!providerFilter ? (
          <UnroutedDisclosure summary={unroutedSummary} rangeLabel={range.id} />
        ) : null}

        <Card className="overflow-hidden">
          <button
            type="button"
            aria-expanded={breakdownOpen}
            onClick={() => setBreakdownOpen((prev) => !prev)}
            className="flex w-full flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-left transition-colors hover:bg-[var(--color-row-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
          >
            <span className="flex items-center gap-2 text-small">
              <CaretRight
                size={12}
                aria-hidden
                className={cx("shrink-0 text-faint transition-transform", breakdownOpen && "rotate-90")}
              />
              <span className="font-medium text-fg">
                All providers, accounts &amp; models
              </span>
              <span className="text-caption text-faint tnum">
                · {providers.length} {providers.length === 1 ? "provider" : "providers"}
              </span>
            </span>
            <span className="text-caption text-faint">Last {range.id}</span>
          </button>

          {breakdownOpen ? (
            <div className="border-t border-rule">
              <UsageTable
                providers={providers}
                totals={totals}
                accountsByProvider={accountsByProvider}
                accountInfo={accountInfo}
                quotaByConnection={quotaByConnection}
                subscriptionByConnection={subscriptionByConnection}
                providerDisplayMap={providerDisplayMap}
                showQuota={isAdmin}
                quotaLoaded={quotaLoaded}
                loading={summary.isLoading}
                emptyText={emptyText}
                expandedProviders={expandedProviders}
                expandedAccounts={expandedAccounts}
                onToggleProvider={handleToggleProvider}
                onToggleAccount={handleToggleAccount}
              />
            </div>
          ) : null}
        </Card>
      </div>}
    </div>
  );
}
