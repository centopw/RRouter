import { Fragment } from "react";
import { Link } from "react-router-dom";
import { ChartLineUp, Stack } from "@phosphor-icons/react";
import { HealthBadge } from "../../components/molecules/HealthBadge";
import { Card, CardHeader, Meter, barText, cx } from "../../components/ui";
import { splitRef } from "../../lib/format";
import type { BoardAccount } from "./board-model";
import { AccountForecastPanel, AccountPreviewLink } from "./limits";
import {
  WINDOW_COLUMNS,
  bucketAccountWindows,
  type WindowCellData,
} from "./overview-model";
import { UsageProviderIcon } from "./provider-badge";
import { capitalized } from "./quota";

function WindowCell({ cell }: { cell: WindowCellData | null }) {
  if (!cell) {
    return (
      <td className="px-2.5 py-3 align-middle">
        <div className="flex flex-col gap-1">
          <span className="text-caption text-faint">—</span>
          <span className="block h-1.5 w-full rounded-full bg-surface-3/50" aria-hidden />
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
        title="Accounts with limits"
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
              <span aria-hidden className="h-2 w-2 rounded-full bg-surface-3" />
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
                                "inline-flex h-7 w-7 max-sm:size-11 items-center justify-center rounded-[var(--radius-control)] transition-colors",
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
          <button type="button" className="inline-flex max-sm:min-h-11 items-center underline" onClick={retryQuotas}>Retry</button>
        </div>
      ) : null}
    </Card>
  );
}
