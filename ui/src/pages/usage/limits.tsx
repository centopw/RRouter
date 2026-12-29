import { useState } from "react";
import { HoverPreview } from "../../components/hover-preview";
import { Badge, cx, type BadgeTone, type DotTone } from "../../components/ui";
import { ago, compact, splitRef, usdDisplay } from "../../lib/format";
import { useAccountUsageHistory } from "../../lib/queries";
import { refusalView } from "../../lib/refusal";
import { defaultChartWindowId, type BoardAccount, type BoardStatusKind } from "./board-model";
import { chartable, LimitChart } from "./limit-chart";
import type { WindowRisk } from "./pace";
import { capitalized, windowLabel } from "./quota";

const STATUS_META: Record<BoardStatusKind, { label: string; tone: BadgeTone; dot: DotTone }> = {
  exhausted: { label: "Exhausted", tone: "neg", dot: "neg" },
  at_risk: { label: "At risk", tone: "warn", dot: "warn" },
  failing: { label: "Failing", tone: "neg", dot: "neg" },
  degraded: { label: "Degraded", tone: "warn", dot: "warn" },
  healthy: { label: "Healthy", tone: "pos", dot: "pos" },
  no_limit: { label: "Not reported", tone: "neutral", dot: "muted" },
  unavailable: { label: "Limits unavailable", tone: "warn", dot: "warn" },
  loading: { label: "Checking…", tone: "neutral", dot: "muted" },
  admin_only: { label: "Active", tone: "neutral", dot: "muted" },
  inactive: { label: "Inactive", tone: "neutral", dot: "muted" },
};

export function AccountPreviewLink({
  item,
  rangeLabel,
}: {
  item: BoardAccount;
  rangeLabel: string;
}) {
  if (!item.connectionId) {
    return <span className="min-w-0 truncate text-muted">{item.accountName}</span>;
  }

  const href = `/providers?inspect=${encodeURIComponent(item.connectionId)}`;
  const topModels = item.models.slice(0, 3);
  const refusal = refusalView(item.refusal);

  const content = (
    <>
      <div className="flex flex-col gap-0.5">
        <div className="flex items-center justify-between gap-2">
          <span className="min-w-0 truncate font-medium text-fg">{item.accountName}</span>
          <Badge tone={STATUS_META[item.status].tone}>{STATUS_META[item.status].label}</Badge>
        </div>
        <span className="truncate text-caption text-faint">
          {item.plan ? `${item.providerLabel} ${capitalized(item.plan)}` : item.providerLabel}
          {item.email ? ` · ${item.email}` : ""}
        </span>
      </div>

      {refusal ? (
        <p className="rounded border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-2 py-1.5 text-caption text-[var(--color-neg-ink)]">
          {refusal.title}: {refusal.description}
        </p>
      ) : item.lastError ? (
        <p className="line-clamp-2 break-words rounded border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-2 py-1.5 font-mono text-caption text-[var(--color-neg-ink)]">
          {item.lastError}
        </p>
      ) : null}

      <div className="flex flex-col gap-1 border-t border-rule pt-2">
        <span className="text-caption font-medium text-muted">
          Top models ({rangeLabel})
        </span>
        {topModels.length > 0 ? (
          <ul role="list" className="flex flex-col gap-1 text-caption tnum">
            {topModels.map((model) => {
              const { id } = splitRef(model.model);
              return (
                <li key={model.model} className="flex items-baseline justify-between gap-2">
                  <span className="min-w-0 truncate font-mono text-ink-soft">
                    {id || model.model}
                  </span>
                  <span className="shrink-0 text-faint">
                    {compact(model.totals.requests)} req · {usdDisplay(model.totals.costMicros)}
                  </span>
                </li>
              );
            })}
            {item.models.length > 3 ? (
              <li className="text-faint">+{item.models.length - 3} more in breakdown table</li>
            ) : null}
          </ul>
        ) : (
          <span className="text-caption text-faint">No requests in the last {rangeLabel}.</span>
        )}
      </div>

      <div className="flex items-center justify-between gap-2 border-t border-rule pt-2 text-caption text-faint">
        <span>{item.fetchedAt ? `Limits checked ${ago(item.fetchedAt)}` : "Click to inspect on Providers"}</span>
      </div>
    </>
  );

  return (
    <HoverPreview
      to={href}
      linkClassName="min-w-0 truncate rounded-[var(--radius-control)] text-accent-text underline-offset-2 hover:underline focus-visible:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
      contentClassName="gap-2.5"
      content={content}
    >
      {item.accountName}
    </HoverPreview>
  );
}

export function AccountForecastPanel({
  connectionId,
  windows,
  now,
}: {
  connectionId: string;
  windows: WindowRisk[];
  now: number;
}) {
  const [selectedId, setSelectedId] = useState<string | null>(() => defaultChartWindowId(windows));

  const activeRisk =
    windows.find((w) => w.window.id === selectedId) ??
    windows.find((w) => w.window.id === defaultChartWindowId(windows)) ??
    windows[0];

  const canChart = activeRisk !== undefined && chartable(activeRisk.window);
  const history = useAccountUsageHistory(
    canChart ? connectionId : null,
    canChart ? activeRisk.window.id : null,
  );

  if (!activeRisk) return null;

  const label = windowLabel(activeRisk.window);

  return (
    <div className="flex flex-col gap-3 border-t border-rule px-4 py-3">
      {windows.length > 1 ? (
        <div
          className="flex flex-wrap items-center gap-1.5"
          role="group"
          aria-label="Chart window"
        >
          {windows.map((risk) => {
            const active = risk.window.id === activeRisk.window.id;
            return (
              <button
                key={risk.window.id}
                type="button"
                aria-pressed={active}
                onClick={() => setSelectedId(risk.window.id)}
                className={cx(
                  "inline-flex min-h-[28px] max-sm:min-h-11 items-center gap-1 rounded-full border px-2.5 py-0.5 text-caption transition-colors",
                  "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
                  active
                    ? "border-accent bg-accent font-medium text-[var(--color-accent-ink)]"
                    : "border-line bg-surface-2 text-muted hover:border-[var(--color-line-strong)] hover:text-fg",
                )}
              >
                <span>{windowLabel(risk.window)}</span>
                <span className="tnum opacity-80">{Math.round(risk.window.used_percent)}%</span>
              </button>
            );
          })}
        </div>
      ) : null}

      {!canChart ? (
        <p className="text-small text-faint">
          Daily forecast charts apply to windows of 2 days or longer ({label} is a short rolling
          window).
        </p>
      ) : history.isLoading ? (
        <p className="text-small text-faint">Loading usage history…</p>
      ) : history.isError ? (
        <p className="text-small text-faint">Usage history is unavailable right now.</p>
      ) : history.data ? (
        <LimitChart
          window={activeRisk.window}
          label={label}
          pace={activeRisk.pace}
          history={history.data}
          now={now}
        />
      ) : null}
    </div>
  );
}

