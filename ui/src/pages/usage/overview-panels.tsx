/**
 * Primary panels for the `/usage` Overview layout:
 * - `OverviewKpiRow`: 4 KPI tiles (Peak Usage, Active Providers, Estimated Days Left, Total Spend).
 * - `TrackedProvidersTable`: ONLY providers/accounts whose quota is tracked, with columns
 *   Provider | 5h Limit | Daily Limit | Weekly Limit | Monthly Limit | Status + lazy inline chart.
 * - `QuotaAlertsCard`: real quota alerts derived from pace/limits (at-risk, exhausted, resetting).
 * - `RecentActivityCard`: latest served requests across providers.
 */

import { Fragment } from "react";
import { Link } from "react-router-dom";
import {
  Bell,
  ChartLineUp,
  CurrencyDollar,
  Info,
  Lightning,
  Pulse,
  ShieldCheck,
  Stack,
  WarningCircle,
} from "@phosphor-icons/react";
import { HealthBadge } from "../../components/molecules/HealthBadge";
import { KpiTile, type KpiTone } from "../../components/molecules/KpiTile";
import { Card, CardHeader, Meter, barText, cx } from "../../components/ui";
import type { UsageEvent } from "../../lib/api";
import { ago, compact, pct, splitRef, usdDisplay } from "../../lib/format";
import { resolveProviderDisplay, type BoardAccount } from "./board-model";
import { AccountForecastPanel, AccountPreviewLink } from "./limits";
import {
  WINDOW_COLUMNS,
  bucketAccountWindows,
  type OverviewKpis,
  type QuotaAlert,
  type WindowCellData,
} from "./overview-model";
import { MiniSparkline } from "./overview-charts";
import { UsageProviderIcon } from "./provider-badge";
import { capitalized } from "./quota";

/** 4 KPI tiles across the top of Usage Overview. Every number comes directly from real API data. */
export function OverviewKpiRow({
  kpis,
  connectionsLoaded,
  quotaError,
  rangeLabel,
  spendSeries,
  isAdmin,
}: {
  kpis: OverviewKpis;
  connectionsLoaded: boolean;
  quotaError: boolean;
  rangeLabel: string;
  spendSeries: ReadonlyArray<number>;
  isAdmin: boolean;
}) {
  const { peakUsage, providers, estimatedDaysLeft, spend } = kpis;

  const daysTone: KpiTone =
    estimatedDaysLeft.kind === "exhausted"
      ? "neg"
      : estimatedDaysLeft.kind === "countdown"
        ? "warn"
        : estimatedDaysLeft.kind === "on_track"
          ? "pos"
          : "info";

  const peakTone: KpiTone =
    peakUsage === null
      ? "info"
      : peakUsage.percent >= 90
        ? "neg"
        : peakUsage.percent >= 70
          ? "warn"
          : "info";

  return (
    <div className="mb-4 grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
      <KpiTile
        icon={<Lightning size={18} weight="fill" />}
        tone={peakTone}
        label={isAdmin && peakUsage !== null ? "Peak Quota Usage" : `Total Usage (${rangeLabel})`}
        value={
          isAdmin && peakUsage !== null ? `${Math.round(peakUsage.percent)}%` : compact(spend.tokens)
        }
        meter={
          isAdmin && peakUsage !== null ? (
            <Meter
              percent={peakUsage.percent}
              label={`Peak quota usage: ${Math.round(peakUsage.percent)}%, ${peakUsage.providerLabel} ${peakUsage.windowLabel}`}
            />
          ) : undefined
        }
        detail={
          isAdmin && peakUsage !== null
            ? `${peakUsage.providerLabel} · ${peakUsage.windowLabel}`
            : `tokens · ${compact(spend.requests)} req`
        }
      />

      <KpiTile
        icon={<Stack size={18} weight="fill" />}
        tone="accent"
        label="Active Providers"
        value={connectionsLoaded ? providers.active : "—"}
        suffix={connectionsLoaded ? `/ ${providers.total}` : undefined}
        detail={
          !connectionsLoaded ? "Account inventory unavailable" : isAdmin
            ? `${providers.tracked} tracked quota${providers.inactive > 0 ? ` · ${providers.inactive} inactive` : ""}`
            : providers.inactive > 0
              ? `${providers.inactive} inactive`
              : "All connected active"
        }
      />

      <KpiTile
        icon={<ShieldCheck size={18} weight="fill" />}
        tone={daysTone}
        label={estimatedDaysLeft.title}
        value={quotaError ? "—" : estimatedDaysLeft.label}
        detail={quotaError ? "Quota data unavailable" : estimatedDaysLeft.detail}
      />

      <KpiTile
        icon={<CurrencyDollar size={18} weight="bold" />}
        tone="info"
        label={`Total Spend (${rangeLabel})`}
        value={usdDisplay(spend.costMicros)}
        detail={
          <>
            {compact(spend.requests)} req
            {spend.errors > 0
              ? ` · ${pct(spend.errorRate)} err`
              : ` · ${compact(spend.tokens)} tok`}
          </>
        }
        aside={
          <div className="hidden sm:block">
            <MiniSparkline values={spendSeries} color="var(--color-series-2)" width={64} height={20} />
          </div>
        }
      />
    </div>
  );
}

function WindowCell({ cell }: { cell: WindowCellData | null }) {
  if (!cell) {
    return (
      <td className="px-2.5 py-3 align-middle">
        <div className="flex flex-col gap-1">
          <span className="text-caption text-faint">—</span>
          <span className="block h-1.5 w-full rounded-full bg-rule/50" aria-hidden />
          <span className="text-caption text-faint">N/A</span>
        </div>
      </td>
    );
  }

  return (
    <td className="px-2.5 py-3 align-middle">
      <div className="flex min-w-[84px] flex-col gap-1">
        <div className="flex items-baseline justify-between gap-1 text-caption tnum">
          <span className={cx("font-medium", barText(cell.percent))}>{cell.primary}</span>
          {cell.meta ? <span className="truncate text-faint">{cell.meta}</span> : null}
        </div>
        <Meter percent={cell.percent} tick={cell.tick} label={cell.ariaLabel} />
        {cell.notable ? (
          <span
            className={cx(
              "truncate text-caption font-medium tnum",
              cell.notable.tone === "neg"
                ? "text-[var(--color-neg)]"
                : "text-[var(--color-warn)]",
            )}
          >
            {cell.notable.text}
          </span>
        ) : null}
      </div>
    </td>
  );
}

/**
 * Providers quota table: strictly shows ONLY accounts with tracked quota (`hasLimits === true`).
 * Accounts without tracked quota are omitted here (their traffic still counts in KPI totals,
 * Usage Breakdown, Usage Trend, and the secondary full breakdown disclosure).
 */
export function TrackedProvidersTable({
  accounts,
  rangeLabel,
  isAdmin,
  quotaLoaded,
  quotaError,
  retryQuotas,
  expandedCharts,
  onToggleChart,
  now,
}: {
  accounts: BoardAccount[];
  rangeLabel: string;
  isAdmin: boolean;
  quotaLoaded: boolean;
  quotaError: boolean;
  retryQuotas: () => void;
  expandedCharts: Set<string>;
  onToggleChart: (key: string) => void;
  now: number;
}) {
  return (
    <Card className="flex min-w-0 flex-col overflow-hidden">
      <CardHeader
        icon={<Stack size={16} />}
        title="Providers"
        meta={isAdmin && quotaLoaded ? `${accounts.length} tracked` : undefined}
        padding="compact"
        className="border-b border-line"
        action={
          <div className="flex items-center gap-3 text-caption">
            <span className="hidden items-center gap-1.5 text-muted sm:inline-flex">
              <span aria-hidden className="h-2 w-2 rounded-full bg-[var(--color-ink-soft)]" />
              Usage
            </span>
            <span className="hidden items-center gap-1.5 text-faint sm:inline-flex">
              <span aria-hidden className="h-2 w-2 rounded-full bg-rule" />
              Limit
            </span>
            <Link
              to="/providers"
              className="text-accent-text underline-offset-2 hover:underline focus-visible:underline"
            >
              View all →
            </Link>
          </div>
        }
      />

      {!isAdmin ? (
        <div className="px-4 py-10 text-center text-small text-faint">
          Provider quota windows are visible to admins only.
        </div>
      ) : quotaError && accounts.length === 0 ? null : !quotaLoaded && accounts.length === 0 ? (
        <div className="px-4 py-10 text-center text-small text-faint">
          Checking tracked provider quotas…
        </div>
      ) : accounts.length === 0 ? (
        <div className="flex flex-col items-center gap-1.5 px-4 py-10 text-center text-small text-faint">
          <span>No providers with tracked quota yet.</span>
          <span className="text-caption">
            Connect a subscription provider (Claude, Codex, OpenCode Go) or add an operator cap on{" "}
            <Link to="/providers" className="text-accent-text underline-offset-2 hover:underline">
              Providers
            </Link>
            .
          </span>
        </div>
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full min-w-[640px] border-collapse text-small">
            <caption className="sr-only">
              Tracked provider quota windows across 5-hour, daily, weekly, and monthly limits
            </caption>
            <thead>
              <tr className="border-b border-line bg-surface-2/60">
                <th scope="col" className="px-3.5 py-2.5 text-left text-caption font-medium text-faint">
                  Provider
                </th>
                {WINDOW_COLUMNS.map((col) => (
                  <th
                    key={col.id}
                    scope="col"
                    className="w-[104px] px-2.5 py-2.5 text-left text-caption font-medium text-faint"
                  >
                    {col.label}
                  </th>
                ))}
                <th scope="col" className="w-[116px] px-3 py-2.5 text-right text-caption font-medium text-faint">
                  Status
                </th>
              </tr>
            </thead>
            <tbody className="divide-y divide-rule">
              {accounts.map((item) => {
                const buckets = bucketAccountWindows(item, now);
                const chartOpen = expandedCharts.has(item.key);
                const canOpenChart = item.connectionId !== null && item.windows.length > 0;
                const titleText = item.plan
                  ? `${item.providerLabel} ${capitalized(item.plan)}`
                  : item.providerLabel;
                const topModelNames = item.models
                  .slice(0, 1)
                  .map((m) => splitRef(m.model).id || m.model)
                  .join(", ");

                return (
                  <Fragment key={item.key}>
                    <tr
                      className={cx(
                        "transition-colors hover:bg-[var(--color-row-hover)]",
                        !item.isActive && "opacity-70",
                      )}
                    >
                      <th scope="row" className="px-3.5 py-3 text-left align-middle font-normal">
                        <div className="flex min-w-[136px] max-w-[190px] items-center gap-2">
                          <span className="shrink-0">
                            <UsageProviderIcon provider={item.provider} size={20} />
                          </span>
                          <div className="flex min-w-0 flex-col">
                            <span className="truncate text-body font-medium text-fg">
                              {titleText}
                            </span>
                            <div className="flex min-w-0 items-baseline gap-1 text-caption">
                              <AccountPreviewLink item={item} rangeLabel={rangeLabel} />
                              {topModelNames ? (
                                <span className="truncate text-faint">· {topModelNames}</span>
                              ) : null}
                            </div>
                          </div>
                        </div>
                      </th>

                      {WINDOW_COLUMNS.map((col) => (
                        <WindowCell key={col.id} cell={buckets[col.id]} />
                      ))}

                      <td className="px-3 py-3 text-right align-middle">
                        <div className="inline-flex items-center justify-end gap-1.5">
                          <HealthBadge status={item.status} />
                          {canOpenChart ? (
                            <button
                              type="button"
                              aria-expanded={chartOpen}
                              aria-label={`Forecast chart for ${titleText} ${item.accountName}`}
                              onClick={() => onToggleChart(item.key)}
                              className={cx(
                                "inline-flex h-7 w-7 items-center justify-center rounded-[var(--radius-control)] transition-colors",
                                "hover:bg-surface-2 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
                                chartOpen ? "bg-surface-2 text-fg" : "text-faint",
                              )}
                            >
                              <ChartLineUp size={15} aria-hidden />
                            </button>
                          ) : null}
                        </div>
                      </td>
                    </tr>

                    {canOpenChart && chartOpen && item.connectionId ? (
                      <tr className="bg-surface-2/40">
                        <td colSpan={6} className="p-0">
                          <AccountForecastPanel
                            connectionId={item.connectionId}
                            windows={item.windows}
                            now={now}
                          />
                        </td>
                      </tr>
                    ) : null}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      {quotaError ? (
        <div className="border-t border-line px-4 py-2 text-caption text-[var(--color-warn)]">
          Could not load all provider quotas.{" "}
          <button type="button" className="underline" onClick={retryQuotas}>Retry</button>
        </div>
      ) : null}
    </Card>
  );
}

/** Right-rail Quota Alerts card derived strictly from real tracked pace/limits. */
export function QuotaAlertsCard({
  alerts,
  isAdmin,
  quotaLoaded,
  quotaError,
  hasTracked,
}: {
  alerts: QuotaAlert[];
  isAdmin: boolean;
  quotaLoaded: boolean;
  quotaError: boolean;
  hasTracked: boolean;
}) {
  return (
    <Card className="flex flex-col gap-3 p-4">
      <CardHeader
        icon={<Bell size={16} />}
        title="Quota Alerts"
        padding="none"
        action={
          <Link
            to="/providers"
            className="text-caption text-accent-text underline-offset-2 hover:underline focus-visible:underline"
          >
            View all →
          </Link>
        }
      />

      {!isAdmin ? (
        <p className="py-3 text-caption text-faint">Quota alerts are visible to admins only.</p>
      ) : quotaError ? (
        <p className="py-3 text-caption text-faint">Quota alerts are unavailable.</p>
      ) : !quotaLoaded ? (
        <p className="py-3 text-caption text-faint">Checking quota headroom…</p>
      ) : !hasTracked ? (
        <p className="py-3 text-caption text-faint">No tracked quotas to monitor.</p>
      ) : alerts.length === 0 ? (
        <p className="py-3 text-caption text-muted">
          All tracked quotas are within safe headroom.
        </p>
      ) : (
        <ul role="list" className="flex flex-col divide-y divide-rule">
          {alerts.map((alert) => {
            const iconWrap =
              alert.severity === "neg"
                ? "bg-[var(--color-neg-tint)] text-[var(--color-neg)]"
                : alert.severity === "warn"
                  ? "bg-[var(--color-warn-tint)] text-[var(--color-warn)]"
                  : "bg-[var(--color-info-tint)] text-[var(--color-info)]";
            const Icon = alert.severity === "info" ? Info : WarningCircle;
            const inner = (
              <div className="flex items-start justify-between gap-2.5 py-2.5 first:pt-0.5 last:pb-0.5">
                <div className="flex min-w-0 items-start gap-2.5">
                  <span
                    aria-hidden
                    className={cx(
                      "mt-0.5 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full",
                      iconWrap,
                    )}
                  >
                    <Icon size={14} weight="fill" />
                  </span>
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <span className="text-small font-medium leading-snug text-fg">
                      {alert.title}
                    </span>
                    <span className="line-clamp-2 text-caption text-faint">{alert.detail}</span>
                  </div>
                </div>
                <span className="shrink-0 pt-0.5 text-caption text-faint tnum">{alert.cue}</span>
              </div>
            );

            return (
              <li key={alert.id}>
                {alert.connectionId ? (
                  <Link
                    to={`/providers?inspect=${encodeURIComponent(alert.connectionId)}`}
                    className="block rounded-[var(--radius-control)] transition-colors hover:bg-[var(--color-row-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                  >
                    {inner}
                  </Link>
                ) : (
                  inner
                )}
              </li>
            );
          })}
        </ul>
      )}
    </Card>
  );
}

/** Right-rail bottom card: newest served requests across all providers. */
export function RecentActivityCard({
  events,
  providerDisplayMap,
  colorByProvider,
  loading,
}: {
  events: ReadonlyArray<UsageEvent>;
  providerDisplayMap: ReadonlyMap<string, string>;
  colorByProvider: ReadonlyMap<string, string>;
  loading: boolean;
}) {
  // Show the 6 newest requests that reached a provider (unrouted has its own disclosure).
  const items = events.filter((ev) => ev.provider.trim() !== "").slice(0, 6);

  return (
    <Card className="flex flex-col gap-3 p-4">
      <CardHeader
        icon={<Pulse size={16} />}
        title="Recent Activity"
        padding="none"
        action={
          <Link
            to="/activity"
            className="text-caption text-accent-text underline-offset-2 hover:underline focus-visible:underline"
          >
            View all →
          </Link>
        }
      />

      {loading && items.length === 0 ? (
        <p className="py-4 text-center text-small text-faint">Loading recent activity…</p>
      ) : items.length === 0 ? (
        <p className="py-4 text-center text-small text-faint">No recent provider requests.</p>
      ) : (
        <ul role="list" className="flex flex-col divide-y divide-rule text-small">
          {items.map((ev, idx) => {
            const totalTok = ev.input_tokens + ev.output_tokens;
            const failed = ev.status >= 400;
            const { id: modelShort } = splitRef(ev.model);
            const providerName = resolveProviderDisplay(ev.provider, providerDisplayMap).label;
            const dotColor = failed
              ? "var(--color-neg)"
              : (colorByProvider.get(ev.provider) ?? "var(--color-series-6)");

            return (
              <li
                key={ev.request_id ?? `${ev.ts}-${idx}`}
                className="flex items-center justify-between gap-2 py-2 first:pt-0.5 last:pb-0.5"
              >
                <div className="flex min-w-0 items-center gap-2">
                  <span
                    aria-hidden
                    className="h-2 w-2 shrink-0 rounded-full"
                    style={{ backgroundColor: dotColor }}
                  />
                  <span className="truncate font-medium text-fg" title={`${providerName} · ${ev.model}`}>
                    {modelShort || ev.model}
                  </span>
                  <span className={cx("shrink-0 text-caption tnum", failed ? "text-[var(--color-neg)]" : "text-muted")}>
                    · {failed ? `HTTP ${ev.status}` : `${compact(totalTok)} tok`}
                  </span>
                </div>
                <span className="shrink-0 text-caption text-faint tnum">{ago(ev.ts)}</span>
              </li>
            );
          })}
        </ul>
      )}
    </Card>
  );
}
