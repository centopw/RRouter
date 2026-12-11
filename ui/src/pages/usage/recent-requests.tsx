import { useState } from "react";
import { Lightning } from "@phosphor-icons/react";
import { RequestInspectorDrawer } from "../../components/request-inspector-drawer";
import { cx } from "../../components/ui";
import type { UsageEvent } from "../../lib/api";
import { compact, ms, splitRef, when } from "../../lib/format";
import { resolveProviderDisplay } from "./board-model";

const COLUMNS = ["Time", "Routed to", "Provider", "API key", "Tokens in → out", "Latency", "Status"];

export function RecentRequestsCard({
  events,
  providerDisplayMap,
  keyNames,
  baseUrl,
  loading,
  rangeLabel,
}: {
  events: ReadonlyArray<UsageEvent>;
  providerDisplayMap: ReadonlyMap<string, string>;
  keyNames: Map<string, string>;
  baseUrl: string;
  loading: boolean;
  rangeLabel: string;
}) {
  const [selected, setSelected] = useState<number | null>(null);
  const rows = events.slice(0, 12);
  const active = (selected !== null ? rows[selected] : null) ?? null;

  return (
    <section
      aria-label="Recent requests"
      className="overflow-hidden rounded-2xl border border-bgw-border bg-bgw-surface"
    >
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-bgw-border px-5 py-3.5">
        <div className="flex items-center gap-2.5">
          <Lightning size={16} aria-hidden className="text-bgw-primary" />
          <h2 className="text-sm font-bold text-bgw-ink">Recent Requests</h2>
          <span className="text-xs text-bgw-muted">Latest {rows.length || 0} in range</span>
        </div>
        <span className="rounded-lg bg-bgw-subtle px-2.5 py-1 font-mono text-xs tabular-nums text-bgw-ink">
          Failures {rows.filter((row) => row.status >= 400 || row.error !== null).length}
        </span>
      </div>

      {loading && rows.length === 0 ? (
        <p className="px-5 py-8 text-center text-xs text-bgw-muted">Loading recent requests…</p>
      ) : rows.length === 0 ? (
        <p className="px-5 py-8 text-center text-xs text-bgw-muted">
          No requests in the last {rangeLabel}.
        </p>
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left text-xs">
            <thead>
              <tr className="border-b border-bgw-border bg-bgw-elevated font-mono text-[11px] uppercase tracking-wider text-bgw-muted">
                {COLUMNS.map((label) => (
                  <th key={label} scope="col" className="px-4 py-2.5 font-medium first:pl-5 last:pr-5">
                    {label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-bgw-border font-mono tabular-nums">
              {rows.map((row, index) => {
                const failed = row.status >= 400 || row.error !== null;
                const providerLabel = resolveProviderDisplay(row.provider, providerDisplayMap).label;
                const keyName = (row.key_id ? keyNames.get(row.key_id) : undefined) ?? "—";
                const { provider, id } = splitRef(row.model);
                return (
                  <tr
                    key={row.request_id || `${row.ts}-${index}`}
                    tabIndex={0}
                    role="button"
                    aria-label={`Inspect request ${row.request_id || when(row.ts)}`}
                    onClick={() => setSelected(index)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        setSelected(index);
                      }
                    }}
                    className="cursor-pointer transition-colors hover:bg-bgw-elevated focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-bgw-primary"
                  >
                    <td className="py-3 pl-5 pr-4 text-bgw-muted" title={when(row.ts)}>
                      {new Date(row.ts * 1000).toLocaleTimeString(undefined, {
                        hour: "2-digit",
                        minute: "2-digit",
                        second: "2-digit",
                        hourCycle: "h23",
                      })}
                    </td>
                    <td className="px-4 py-3 font-semibold text-bgw-ink">
                      <span className="text-bgw-muted">{provider ?? row.provider}/</span>
                      {id}
                    </td>
                    <td className="px-4 py-3 font-sans text-bgw-ink">{providerLabel}</td>
                    <td className="px-4 py-3 text-bgw-muted">{keyName}</td>
                    <td className="px-4 py-3 text-right text-bgw-ink">
                      {compact(row.input_tokens)} → {compact(row.output_tokens)}
                    </td>
                    <td className="px-4 py-3 text-right text-bgw-muted">{ms(row.latency_ms)}</td>
                    <td className="py-3 pl-4 pr-5 text-right">
                      <span
                        className={cx(
                          "rounded px-2 py-0.5",
                          failed
                            ? "bg-[var(--color-neg-tint)] text-[var(--color-neg)]"
                            : "bg-bgw-sage-soft text-bgw-sage",
                        )}
                      >
                        {row.status || "err"}
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      <RequestInspectorDrawer
        row={active}
        onClose={() => setSelected(null)}
        baseUrl={baseUrl}
        keyNames={keyNames}
        providerName={active ? resolveProviderDisplay(active.provider, providerDisplayMap).label : undefined}
        onPrev={selected !== null && selected > 0 ? () => setSelected(selected - 1) : null}
        onNext={selected !== null && selected < rows.length - 1 ? () => setSelected(selected + 1) : null}
        positionLabel={selected !== null ? `${selected + 1} / ${rows.length}` : undefined}
      />
    </section>
  );
}
