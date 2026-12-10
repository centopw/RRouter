import { useDeferredValue, useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Card, EmptyState, Input, Segmented, cx } from "../../components/ui";
import { ErrorNote } from "../../components/molecules/ErrorNote";
import { api } from "../../lib/api";
import { compact, ms, usdDisplay } from "../../lib/format";
import {
  ATTRIBUTION_GROUPS,
  attributionEmptyLabel,
  attributionErrorRate,
  attributionGroupLabel,
  attributionQuery,
  attributionRows,
  attributionTokens,
  type AttributionGroup,
  type UsageAttributionRow,
} from "./attribution-model";

const HEAD_LEFT = "px-3 py-2 text-left text-caption font-medium text-faint";
const HEAD_RIGHT = "px-3 py-2 text-right text-caption font-medium text-faint";

function AttributionTable({
  rows,
  group,
}: {
  rows: UsageAttributionRow[];
  group: AttributionGroup;
}) {
  const empty = attributionEmptyLabel(group);
  return (
    <div className="overflow-x-auto">
      <table className="w-full min-w-[640px] border-collapse text-small">
        <caption className="sr-only">Usage by {attributionGroupLabel(group)}</caption>
        <thead>
          <tr className="border-b border-line">
            <th scope="col" className={cx(HEAD_LEFT, "px-4")}>
              {attributionGroupLabel(group)}
            </th>
            <th scope="col" className={cx(HEAD_RIGHT, "w-[92px]")}>
              Requests
            </th>
            <th scope="col" className={cx(HEAD_RIGHT, "w-[96px]")}>
              Tokens
            </th>
            <th scope="col" className={cx(HEAD_RIGHT, "w-[104px]")}>
              Spend
            </th>
            <th scope="col" className={cx(HEAD_RIGHT, "w-[78px]")}>
              Errors
            </th>
            <th scope="col" className={cx(HEAD_RIGHT, "w-[92px]")}>
              Avg latency
            </th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr
              key={row.value ?? "__unattributed"}
              className="border-b border-rule last:border-0 hover:bg-[var(--color-row-hover)]"
            >
              <td className="max-w-0 px-4 py-2.5">
                <span
                  className={cx(
                    "block truncate",
                    row.value === null ? "text-faint italic" : "font-mono text-fg",
                  )}
                  title={row.value ?? empty}
                >
                  {row.value ?? empty}
                </span>
              </td>
              <td className="px-3 py-2.5 text-right text-small tnum">{compact(row.requests)}</td>
              <td className="px-3 py-2.5 text-right text-small tnum">
                {compact(attributionTokens(row))}
              </td>
              <td className="px-3 py-2.5 text-right text-small tnum">
                {usdDisplay(row.cost_micros, { dash: true })}
              </td>
              <td
                className={cx(
                  "px-3 py-2.5 text-right text-small tnum",
                  row.errors > 0 ? "text-neg" : "text-faint",
                )}
              >
                {row.requests === 0 ? "—" : `${attributionErrorRate(row).toFixed(1)}%`}
              </td>
              <td className="px-3 py-2.5 text-right text-small tnum text-muted">
                {ms(row.avg_latency_ms)}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function UsageAttributionCard({
  hours,
  rangeLabel,
}: {
  hours: number | null;
  rangeLabel: string;
}) {
  const [group, setGroup] = useState<AttributionGroup>("session");
  const [session, setSession] = useState("");
  const [endUser, setEndUser] = useState("");
  const [tag, setTag] = useState("");
  const applied = useDeferredValue({ session, endUser, tag });
  const query = attributionQuery({ hours, group, ...applied });
  const rows = useQuery({
    queryKey: ["usage-attribution", query] as const,
    queryFn: async () => {
      const body = await api.get<unknown>(`/api/usage/summary?${query}`);
      return attributionRows(body);
    },
    refetchInterval: 20_000,
    placeholderData: keepPreviousData,
  });
  const data = rows.data ?? [];

  return (
    <section id="usage-attribution" aria-labelledby="usage-attribution-heading" className="mb-5">
      <div className="mb-2.5 flex flex-wrap items-baseline justify-between gap-2">
        <h2 id="usage-attribution-heading" className="text-small font-semibold text-fg">
          Attribution
        </h2>
        <span className="text-caption text-faint">
          Grouped by session, end user or tag · last {rangeLabel}
        </span>
      </div>

      <Card className="overflow-hidden">
        <div className="flex flex-wrap items-end gap-3 border-b border-rule px-4 py-3">
          <div className="flex flex-col gap-1">
            <span className="text-caption text-faint">Group by</span>
            <Segmented
              options={ATTRIBUTION_GROUPS.map((item) => ({ id: item.id, label: item.label }))}
              value={group}
              onChange={setGroup}
              ariaLabel="Group usage by"
            />
          </div>
          <label className="flex w-[190px] flex-col gap-1">
            <span className="text-caption text-faint">Session id</span>
            <Input
              value={session}
              onChange={setSession}
              placeholder="x-session-id"
              size="sm"
              mono
              ariaLabel="Filter usage by session id"
            />
          </label>
          <label className="flex w-[170px] flex-col gap-1">
            <span className="text-caption text-faint">End user</span>
            <Input
              value={endUser}
              onChange={setEndUser}
              placeholder="user@example.com"
              size="sm"
              ariaLabel="Filter usage by end user"
            />
          </label>
          <label className="flex w-[150px] flex-col gap-1">
            <span className="text-caption text-faint">Tag</span>
            <Input
              value={tag}
              onChange={setTag}
              placeholder="team-alpha"
              size="sm"
              mono
              ariaLabel="Filter usage by tag"
            />
          </label>
        </div>

        {rows.isError ? (
          <div className="px-4 py-3">
            <ErrorNote
              title="Could not load attribution"
              error={rows.error}
              onRetry={() => void rows.refetch()}
            />
          </div>
        ) : rows.isLoading ? (
          <p role="status" className="px-5 py-6 text-small text-muted">
            Loading attribution…
          </p>
        ) : data.length === 0 ? (
          <EmptyState>
            No {attributionGroupLabel(group).toLowerCase()} in this range. Requests that carried a
            session, end-user or tag header appear here.
          </EmptyState>
        ) : (
          <AttributionTable rows={data} group={group} />
        )}
      </Card>
    </section>
  );
}
