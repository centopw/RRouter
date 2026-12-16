import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import {
  CaretDown,
  CaretRight,
  CaretUp,
  Gauge,
  Info,
  WarningCircle,
} from "@phosphor-icons/react";
import { useToast } from "../../components/toast";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  ErrorNote,
  Segmented,
  cx,
} from "../../components/ui";
import { compact, pct } from "../../lib/format";
import { useContextWaste, useDismissDoctorFinding } from "../../lib/queries";
import {
  CONTEXT_RANGES,
  buildClientRows,
  buildContextHeadline,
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
  { key: "avg_tokens", label: "Avg tokens", align: "right" },
  { key: "calls", label: "Calls", align: "right" },
  { key: "called_sessions", label: "Called sessions", align: "right" },
  { key: "est_usd_cached", label: "Est. $ (cached / uncached)", align: "right" },
];

function WasteFindingRow({
  finding,
  dismissed,
  isAdmin,
  busy,
  onToggleDismiss,
}: {
  finding: DescribedFinding;
  dismissed: boolean;
  isAdmin: boolean;
  busy: boolean;
  onToggleDismiss: (fingerprint: string, nextDismissed: boolean) => void;
}) {
  const isWarn = finding.severity === "warn";
  const Icon = isWarn ? WarningCircle : Info;
  return (
    <li
      className={cx(
        "flex flex-wrap items-start justify-between gap-3 rounded-xl border px-3.5 py-2.5",
        dismissed
          ? "border-line bg-surface-2/60 opacity-75"
          : isWarn
            ? "border-[var(--color-warn-line)] bg-[var(--color-warn-tint)]"
            : "border-line bg-surface-2",
      )}
    >
      <div className="flex min-w-0 flex-1 items-start gap-2.5">
        <span
          aria-hidden
          className={cx(
            "mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full",
            dismissed
              ? "text-faint"
              : isWarn
                ? "text-[var(--color-warn)]"
                : "text-[var(--color-info)]",
          )}
        >
          <Icon size={16} weight="fill" />
        </span>
        <div className="min-w-0 flex-1">
          <p className="text-small font-medium text-fg">{finding.title}</p>
          <p className="mt-0.5 text-caption leading-relaxed text-muted">{finding.detail}</p>
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-2 self-center">
        {finding.action ? (
          <Link
            to={finding.action.to}
            className="text-caption font-medium text-accent-text underline-offset-2 hover:underline focus-visible:underline"
          >
            {finding.action.label}
          </Link>
        ) : null}
        {isAdmin && finding.fingerprint ? (
          <Button
            variant="quiet"
            size="sm"
            disabled={busy}
            loading={busy}
            pendingLabel={dismissed ? "Restoring…" : "Dismissing…"}
            ariaLabel={dismissed ? `Undismiss ${finding.title}` : `Dismiss ${finding.title}`}
            onClick={() => onToggleDismiss(finding.fingerprint!, !dismissed)}
          >
            {dismissed ? "Undismiss" : "Dismiss"}
          </Button>
        ) : null}
      </div>
    </li>
  );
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
  const [showDismissed, setShowDismissed] = useState(false);
  const [pendingFingerprint, setPendingFingerprint] = useState<string | null>(null);

  const selectedRange = CONTEXT_RANGES.find((option) => option.id === range) ?? CONTEXT_RANGES[1];
  const query = useContextWaste(selectedRange.hours, teamId);
  const dismissFinding = useDismissDoctorFinding();
  const data = query.data;

  const headline = useMemo(() => buildContextHeadline(data), [data]);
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
    <Card className="mb-4 min-w-0 overflow-hidden">
      <CardHeader
        icon={<Gauge size={16} />}
        title="Context efficiency"
        meta={
          data && data.enabled && data.requests > 0
            ? `${compact(data.requests)} requests · ${compact(data.sessions)} ${data.sessions === 1 ? "session" : "sessions"}`
            : undefined
        }
        padding="compact"
        className="border-b border-line"
        action={
          <Segmented
            options={CONTEXT_RANGES.map((option) => ({ id: option.id, label: option.label }))}
            value={range}
            onChange={setRange}
            ariaLabel="Context efficiency time range"
          />
        }
      />

      <div className="flex flex-col gap-5 p-5">
        {query.isError ? (
          <ErrorNote
            title="Could not load context efficiency"
            error={query.error}
            onRetry={() => void query.refetch()}
          />
        ) : query.isPending || !data ? (
          <p className="py-4 text-center text-small text-faint">Loading context efficiency…</p>
        ) : !data.enabled ? (
          <div className="flex flex-col items-start gap-2 rounded-xl border border-line bg-surface-2 px-4 py-4">
            <p className="text-small font-medium text-fg">Context analytics is turned off</p>
            <p className="max-w-[66ch] text-caption leading-relaxed text-muted">
              Turn on Context analytics to measure tool-definition share, unused MCP servers, and
              oversized tool results without storing message text.
            </p>
            <Link
              to="/settings/runtime"
              className="text-caption font-medium text-accent-text underline-offset-2 hover:underline focus-visible:underline"
            >
              Open Settings → Runtime
            </Link>
          </div>
        ) : data.requests === 0 ? (
          <div className="flex flex-col items-start gap-1 rounded-xl border border-line bg-surface-2 px-4 py-4">
            <p className="text-small font-medium text-fg">No context analytics yet for this range</p>
            <p className="max-w-[66ch] text-caption leading-relaxed text-muted">
              Context efficiency data appears automatically as chat, messages, and responses
              traffic flows through the gateway.
            </p>
          </div>
        ) : (
          <>
            <div>
              <dl className="grid grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-3 lg:grid-cols-5">
                <div>
                  <dt className="text-caption text-faint">Requests analyzed</dt>
                  <dd className="num mt-0.5 text-small text-fg">{headline.requestsAndSessions}</dd>
                </div>
                <div>
                  <dt className="text-caption text-faint">Tool-def share (median)</dt>
                  <dd className="num mt-0.5 text-small text-fg">{headline.toolShare}</dd>
                </div>
                <div>
                  <dt className="text-caption text-faint">Avg context / req</dt>
                  <dd className="num mt-0.5 text-small text-fg">{headline.avgContext}</dd>
                </div>
                <div>
                  <dt className="text-caption text-faint">Unused tool tokens</dt>
                  <dd className="num mt-0.5 text-small text-fg">{headline.unusedTokens}</dd>
                </div>
                <div className="col-span-2 sm:col-span-2 lg:col-span-1">
                  <dt className="text-caption text-faint">Est. wasted $</dt>
                  <dd className="num mt-0.5 text-small text-fg">{headline.wastedUsd}</dd>
                </div>
              </dl>
              <p className="mt-3 text-caption text-faint">
                Prompt caching cuts dollar cost on static tool definitions, but unused schemas
                still consume the same context-window space on every turn.
              </p>
            </div>

            {activeFindings.length > 0 || dismissedFindings.length > 0 ? (
              <section aria-label="Context efficiency findings" className="border-t border-line pt-4">
                <h3 className="mb-2.5 text-caption font-semibold uppercase tracking-wide text-faint">
                  Findings
                </h3>
                {activeFindings.length > 0 ? (
                  <ul role="list" className="flex flex-col gap-2">
                    {activeFindings.map((finding) => (
                      <WasteFindingRow
                        key={finding.key}
                        finding={finding}
                        dismissed={false}
                        isAdmin={isAdmin}
                        busy={finding.fingerprint !== undefined && pendingFingerprint === finding.fingerprint}
                        onToggleDismiss={handleToggleDismiss}
                      />
                    ))}
                  </ul>
                ) : (
                  <p className="rounded-xl border border-line bg-surface-2 px-3.5 py-2.5 text-caption text-muted">
                    All findings for this range are dismissed.
                  </p>
                )}

                {dismissedFindings.length > 0 ? (
                  <div className="mt-3">
                    <button
                      type="button"
                      aria-expanded={showDismissed}
                      onClick={() => setShowDismissed((prev) => !prev)}
                      className="inline-flex items-center gap-1.5 text-caption font-medium text-muted transition-colors hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                    >
                      {showDismissed ? (
                        <CaretDown size={12} aria-hidden />
                      ) : (
                        <CaretRight size={12} aria-hidden />
                      )}
                      <span>
                        {showDismissed
                          ? `Hide ${dismissedFindings.length} dismissed`
                          : `Show ${dismissedFindings.length} dismissed`}
                      </span>
                    </button>
                    {showDismissed ? (
                      <ul role="list" className="mt-2.5 flex flex-col gap-2">
                        {dismissedFindings.map((finding) => (
                          <WasteFindingRow
                            key={finding.key}
                            finding={finding}
                            dismissed
                            isAdmin={isAdmin}
                            busy={
                              finding.fingerprint !== undefined &&
                              pendingFingerprint === finding.fingerprint
                            }
                            onToggleDismiss={handleToggleDismiss}
                          />
                        ))}
                      </ul>
                    ) : null}
                  </div>
                ) : null}
              </section>
            ) : null}

            {sortedGroups.length > 0 ? (
              <section aria-label="Tool groups" className="border-t border-line pt-4">
                <div className="mb-2.5 flex items-baseline justify-between gap-2">
                  <h3 className="text-caption font-semibold uppercase tracking-wide text-faint">
                    Tool groups
                  </h3>
                  <span className="text-caption text-faint tnum">
                    {sortedGroups.length} {sortedGroups.length === 1 ? "group" : "groups"}
                  </span>
                </div>
                <div className="overflow-x-auto rounded-xl border border-line">
                  <table className="w-full min-w-[660px] border-collapse text-small">
                    <caption className="sr-only">
                      Declared tool groups sorted by token usage and calls
                    </caption>
                    <thead>
                      <tr className="border-b border-line bg-surface-2/70">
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
                                "px-3 py-2 text-caption font-medium text-faint",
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
                    <tbody className="divide-y divide-rule">
                      {sortedGroups.map((group) => (
                        <tr
                          key={`${group.kind}:${group.name}`}
                          className="transition-colors hover:bg-[var(--color-row-hover)]"
                        >
                          <th scope="row" className="px-3 py-2 text-left font-normal">
                            <div className="flex items-center gap-2">
                              <span className="font-mono text-caption font-medium text-fg">
                                {toolGroupLabel(group.name, group.kind)}
                              </span>
                              {group.unused ? <Badge tone="warn">unused</Badge> : null}
                            </div>
                          </th>
                          <td className="px-3 py-2 text-caption text-muted">
                            {toolGroupKindLabel(group.kind)}
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-caption text-fg tnum">
                            {compact(group.requests)}
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-caption text-fg tnum">
                            {compact(group.avg_tokens)}
                          </td>
                          <td
                            className={cx(
                              "px-3 py-2 text-right font-mono text-caption tnum",
                              group.calls > 0 ? "text-fg" : "text-faint",
                            )}
                          >
                            {compact(group.calls)}
                          </td>
                          <td
                            className={cx(
                              "px-3 py-2 text-right font-mono text-caption tnum",
                              group.called_sessions > 0 ? "text-fg" : "text-faint",
                            )}
                          >
                            {compact(group.called_sessions)}
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-caption text-fg tnum">
                            <span>{formatUsdEstimate(group.est_usd_cached)}</span>
                            <span className="text-faint">
                              {" / "}
                              {formatUsdEstimate(group.est_usd_uncached)}
                            </span>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </section>
            ) : null}

            {clientRows.length > 0 ? (
              <section aria-label="Context efficiency by client" className="border-t border-line pt-4">
                <h3 className="mb-2.5 text-caption font-semibold uppercase tracking-wide text-faint">
                  By client
                </h3>
                <div className="overflow-x-auto rounded-xl border border-line">
                  <table className="w-full min-w-[520px] border-collapse text-small">
                    <caption className="sr-only">
                      Context efficiency breakdown by client
                    </caption>
                    <thead>
                      <tr className="border-b border-line bg-surface-2/70 text-caption text-faint">
                        <th scope="col" className="px-3 py-2 text-left font-medium">Client</th>
                        <th scope="col" className="px-3 py-2 text-right font-medium">Requests</th>
                        <th scope="col" className="px-3 py-2 text-right font-medium">Sessions</th>
                        <th scope="col" className="px-3 py-2 text-right font-medium">Avg context</th>
                        <th scope="col" className="px-3 py-2 text-right font-medium">Tool share</th>
                        <th scope="col" className="px-3 py-2 text-right font-medium">Unused tokens</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-rule">
                      {clientRows.map((client) => (
                        <tr
                          key={client.id}
                          className="transition-colors hover:bg-[var(--color-row-hover)]"
                        >
                          <th scope="row" className="px-3 py-2 text-left text-caption font-medium text-fg">
                            {client.label}
                          </th>
                          <td className="px-3 py-2 text-right font-mono text-caption text-fg tnum">
                            {compact(client.requests)}
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-caption text-muted tnum">
                            {compact(client.sessions)}
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-caption text-fg tnum">
                            {compact(client.avgTotalTokens)} tok
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-caption text-fg tnum">
                            {pct(client.toolSharePercent)}
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-caption text-muted tnum">
                            {compact(client.unusedGroupTokens)} tok
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </section>
            ) : null}
          </>
        )}
      </div>
    </Card>
  );
}
