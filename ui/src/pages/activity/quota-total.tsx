import type { AccountQuotaRow, AccountQuotaWindow, Connection } from "../../lib/api";
import { Meter, barText, cx } from "../../components/ui";
import { compact, pct, usdDisplay } from "../../lib/format";
import { QUOTA_WINDOWS } from "../providers/types";
import { resetsIn } from "../usage/quota";

type Unit = "cost" | "tokens" | "requests";

type Dimension = {
  unit: Unit;
  noun: string;
  limit: (row: AccountQuotaRow) => number;
  used: (row: AccountQuotaRow) => number;
  format: (value: number) => string;
};

const DIMENSIONS: Dimension[] = [
  {
    unit: "cost",
    noun: "spend",
    limit: (row) => row.max_cost_micros,
    used: (row) => row.cost_micros,
    format: (micros) => usdDisplay(micros),
  },
  {
    unit: "tokens",
    noun: "token",
    limit: (row) => row.max_tokens,
    used: (row) => row.tokens,
    format: (value) => compact(value),
  },
  {
    unit: "requests",
    noun: "request",
    limit: (row) => row.max_requests,
    used: (row) => row.requests,
    format: (value) => compact(value),
  },
];

export type QuotaTotal = {
  window: AccountQuotaWindow;
  unit: Unit;
  noun: string;
  used: number;
  limit: number;
  percent: number;
  limited: number;
  accounts: number;
  detail: string;
  resets_at: number | null;
};

export function hasLimit(row: AccountQuotaRow): boolean {
  return (
    row.is_active && (row.max_cost_micros > 0 || row.max_tokens > 0 || row.max_requests > 0)
  );
}

export function quotaTotals(quotas: AccountQuotaRow[], connections: Connection[]): QuotaTotal[] {
  const active = new Set<string>(
    connections.filter((connection) => connection.is_active).map((connection) => connection.id),
  );
  for (const quota of quotas) if (quota.is_active) active.add(quota.connection_id);

  const totals: QuotaTotal[] = [];
  for (const { id: window } of QUOTA_WINDOWS) {
    const limited = quotas.filter((row) => row.window === window && hasLimit(row));
    if (limited.length === 0) continue;
    const dimension = DIMENSIONS.find((candidate) =>
      limited.some((row) => candidate.limit(row) > 0),
    )!;
    const counted = limited.filter((row) => dimension.limit(row) > 0);
    const used = counted.reduce((total, row) => total + dimension.used(row), 0);
    const limit = counted.reduce((total, row) => total + dimension.limit(row), 0);
    const resets = counted
      .map((row) => row.resets_at)
      .filter((ts): ts is number => ts !== null);
    totals.push({
      window,
      unit: dimension.unit,
      noun: dimension.noun,
      used,
      limit,
      percent: limit > 0 ? (used / limit) * 100 : 0,
      limited: counted.length,
      accounts: Math.max(active.size, counted.length),
      detail: `${dimension.format(used)} of ${dimension.format(limit)}`,
      resets_at: resets.length > 0 ? Math.min(...resets) : null,
    });
  }
  return totals;
}

function TotalLine({ total }: { total: QuotaTotal }) {
  const name = `${total.window.charAt(0).toUpperCase()}${total.window.slice(1)} ${total.noun}`;
  const reset = resetsIn(total.resets_at);
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1.5 text-small">
      <span className="w-[112px] shrink-0 font-medium text-fg">{name}</span>
      <span className={cx("tnum", barText(total.percent))}>{total.detail}</span>
      <Meter
        percent={total.percent}
        label={reset ? `${name} quota used, ${reset}` : `${name} quota used`}
        className="max-w-[220px]"
      />
      <span className={cx("tnum", barText(total.percent))}>{pct(total.percent)}</span>
      {reset ? <span className="text-faint tnum">{reset}</span> : null}
      <span className="text-faint tnum">
        {total.limited} of {total.accounts} active{" "}
        {total.accounts === 1 ? "account" : "accounts"} {total.limited === 1 ? "has" : "have"} a{" "}
        {total.window} {total.noun}{" "}
        limit
      </span>
    </div>
  );
}

export function QuotaTotalLine({
  quotas,
  connections,
}: {
  quotas: AccountQuotaRow[];
  connections: Connection[];
}) {
  const totals = quotaTotals(quotas, connections);
  if (totals.length === 0) return null;
  return (
    <div className="flex flex-col gap-2">
      {totals.map((total) => (
        <TotalLine key={total.window} total={total} />
      ))}
    </div>
  );
}
