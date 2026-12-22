import { useMemo } from "react";
import { Link } from "react-router-dom";
import { HourHeat, StackedColumns } from "../../components/charts";
import { Tile } from "../../components/molecules/Tile";
import { ProviderLogo } from "../../components/provider-icon";
import { cx } from "../../lib/cx";
import { bucketLabel, rangeOf, windowStarts } from "../../lib/activity";
import type { UsageSummaryRow } from "../../lib/api";
import { compact, splitRef } from "../../lib/format";
import { useCompressionStats, useUsageSeries } from "../../lib/queries";
import type { BoardAccount } from "./board-model";
import { resolveProviderDisplay } from "./board-model";
import { limitLeft, limitResetAt, nextToRunOut, shortLabel, timeSpan, type ProviderCapacity } from "./capacity";
import { buildRequestFlow } from "./flow-model";
import { RequestFlowChart } from "./request-flow";

const LINK = "inline-flex min-h-11 items-center self-start text-body font-semibold text-accent-text";
const HOUR_S = 3600;

export function FlowTile({ rows, labels, wide }: {
  rows: ReadonlyArray<UsageSummaryRow>;
  labels: ReadonlyMap<string, string>;
  wide: boolean;
}) {
  const flow = useMemo(
    () =>
      buildRequestFlow(
        rows,
        (provider) => shortLabel(resolveProviderDisplay(provider, labels).label),
        (model) => splitRef(model).id || model,
      ),
    [rows, labels],
  );
  return (
    <Tile
      title="Where requests go"
      aside={`${compact(flow.total)} requests`}
      className={wide ? undefined : "min-[1180px]:col-span-8"}
    >
      {flow.total > 0 ? (
        <RequestFlowChart flow={flow} height={292} />
      ) : (
        <p className="my-auto py-12 text-center text-body text-muted">No requests in this window.</p>
      )}
    </Tile>
  );
}

function outlook(account: BoardAccount, now: number): string {
  const resetAt = limitResetAt(account);
  if (limitLeft(account) <= 0) return resetAt === null ? "Out" : `Out, back in ${timeSpan(resetAt - now)}`;
  if (account.earliestHitAt !== null) return `Runs out in ${timeSpan(account.earliestHitAt - now)}`;
  return resetAt === null ? "Within its limit" : "Lasts until reset";
}

export function NextToRunOutTile({ providers, now, open, onToggle }: {
  providers: ProviderCapacity[];
  now: number;
  open: boolean;
  onToggle: () => void;
}) {
  const accounts = nextToRunOut(providers);
  if (accounts.length === 0) return null;
  return (
    <Tile title="Next to run out" aside="Limit left" className="min-[1180px]:col-span-4">
      <ul className="flex flex-1 flex-col justify-evenly gap-1">
        {accounts.slice(0, 5).map((account) => {
          const left = limitLeft(account);
          const resetAt = limitResetAt(account);
          return (
            <li key={account.key} className="flex min-h-[50px] items-center gap-3">
              <ProviderLogo provider={account.provider} />
              <div className="min-w-0 flex-1">
                <p className="truncate text-body font-semibold">{account.accountName}</p>
                <p className="truncate text-small text-muted">{outlook(account, now)}</p>
              </div>
              <div
                className="w-[76px] shrink-0 text-right"
                data-tip={[account.worstWindow?.window.label, resetAt === null ? null : `Resets in ${timeSpan(resetAt - now)}`]
                  .filter(Boolean)
                  .join("\n") || undefined}
              >
                <span className="num text-body font-semibold">{left}%</span>
                <span className="mt-1 block h-2 overflow-hidden rounded-full bg-surface-3">
                  <span
                    className={cx("block h-full rounded-full", account.earliestHitAt === null ? "bg-pos-fill" : "bg-tile-amber")}
                    style={{ width: `${left}%` }}
                  />
                </span>
              </div>
            </li>
          );
        })}
      </ul>
      <button type="button" aria-expanded={open} aria-controls="accounts" onClick={onToggle} className={cx(LINK, "-mb-2.5")}>
        {open ? "Hide the account table" : `All ${accounts.length} accounts with limits`}
      </button>
    </Tile>
  );
}

const MONTH = rangeOf("30d");

export function TokenHistoryTile() {
  const series = useUsageSeries(MONTH.hours, MONTH.bucket);
  const columns = useMemo(() => {
    const now = Math.floor((series.dataUpdatedAt || Date.now()) / 1000);
    const byStart = new Map((series.data ?? []).map((row) => [row.start, row]));
    return windowStarts(MONTH, now).map((start) => {
      const row = byStart.get(start);
      const base = row ? row.input_tokens + row.output_tokens + row.cache_write_tokens : 0;
      const top = row?.cache_read_tokens ?? 0;
      const label = bucketLabel(start, MONTH.seconds, now);
      return { base, top, label, tip: `${label}\n${compact(base)} new\n${compact(top)} from cache` };
    });
  }, [series.data, series.dataUpdatedAt]);
  return (
    <Tile
      title="Tokens, 30 days"
      className="min-[1180px]:col-span-5"
      aside={
        <span className="flex gap-4">
          <Key className="bg-pos-fill">New</Key>
          <Key className="bg-pos-fill/38">From cache</Key>
        </span>
      }
    >
      <StackedColumns columns={columns} height={190} label="Tokens per day for 30 days" />
    </Tile>
  );
}

function Key({ className, children }: { className: string; children: string }) {
  return (
    <span className="inline-flex items-center gap-1.5">
      <span aria-hidden className={cx("size-2 rounded-[3px]", className)} />
      {children}
    </span>
  );
}

export function BusyHoursTile() {
  const series = useUsageSeries(168, "hour");
  const rows = useMemo(() => {
    const now = new Date(series.dataUpdatedAt || Date.now());
    const byStart = new Map((series.data ?? []).map((row) => [row.start, row.requests]));
    return Array.from({ length: 7 }, (_, day) => {
      const midnight = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 6 + day);
      const label = midnight.toLocaleDateString(undefined, { weekday: "short" });
      return {
        label,
        cells: Array.from({ length: 24 }, (_, hour) => {
          const at = new Date(midnight).setHours(hour) / 1000;
          const value = byStart.get(at - (at % HOUR_S)) ?? 0;
          return { value, tip: `${label} ${String(hour).padStart(2, "0")}:00\n${value.toLocaleString()} requests` };
        }),
      };
    });
  }, [series.data, series.dataUpdatedAt]);
  return (
    <Tile title="Busy hours" aside="7 days" className="min-[760px]:col-span-7 min-[1180px]:col-span-4">
      <HourHeat rows={rows} height={190} label="Requests by weekday and hour" />
    </Tile>
  );
}

export function SavedTokensTile({ hours, rangeLabel }: { hours: number; rangeLabel: string }) {
  const stats = useCompressionStats(hours);
  const saved = (stats.data?.rtk_saved_tokens_estimate ?? 0) + (stats.data?.context_saved_tokens_estimate ?? 0);
  return (
    <Tile className="min-h-[190px] min-[760px]:col-span-5 min-[1180px]:col-span-3">
      <svg aria-hidden viewBox="0 0 300 120" preserveAspectRatio="none" className="pointer-events-none absolute inset-x-0 bottom-[60px] h-[64px] w-full">
        {Array.from({ length: 9 }, (_, index) => (
          <path
            key={index}
            d={`M0,${8 + index * 13}C140,${8 + index * 13} 150,${74 + index * 4} 300,${74 + index * 4}`}
            fill="none"
            className="stroke-pos-fill"
            strokeWidth={index % 4 === 1 ? 3 : 1.4}
            opacity={index % 4 === 1 ? 0.7 : 0.25}
            vectorEffect="non-scaling-stroke"
          />
        ))}
      </svg>
      <p className="relative text-kpi font-bold max-sm:text-[34px]">{compact(saved)}</p>
      <p className="relative text-small text-muted">tokens saved by compression in {rangeLabel}</p>
      <Link to="/compression" viewTransition className={cx(LINK, "relative mt-auto")}>Compression settings</Link>
    </Tile>
  );
}
