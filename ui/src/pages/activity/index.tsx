import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { MagnifyingGlassIcon } from "@phosphor-icons/react";
import { LiveStamp } from "../../components/live-stamp";
import {
  AlertBanner,
  Badge,
  Button,
  Card,
  Divider,
  EmptyState,
  ErrorNote,
  FilterChip,
  Heading,
  PageHeader,
  Segmented,
  Select,
  statusText,
} from "../../components/ui";
import { compact, pct } from "../../lib/format";
import {
  modelRefFor,
  requestedRefOf,
  routedTargetOf,
  sameAsRef,
} from "../../lib/model-ref";
import { RANGES, incidentOf, rangeOf, type Incident, type RangeId } from "../../lib/activity";
import { useUrlFilterState } from "../../lib/url-state";
import {
  useAccountQuotas,
  useCompressionStats,
  useConnections,
  useIsAdmin,
  useKeys,
  useLiveUsage,
  useModels,
  useTeams,
  useUsage,
  useUsageSummary,
} from "../../lib/queries";
import type { UsageEvent } from "../../lib/api";
import { RequestDetailDialog, RequestLog } from "./request-log";
import { QuotaTotalLine, hasLimit } from "./quota-total";
import { LiveRoutingCard } from "../../components/live-routing";
import { ActivitySummary } from "./summary";
import { Onboarding } from "./onboarding";

const DISMISSED_INCIDENTS = "rrouter.activity.dismissed-incidents";
const DISMISSED_LIMIT = 32;

function readDismissed(): string[] {
  try {
    const raw = localStorage.getItem(DISMISSED_INCIDENTS);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((value): value is string => typeof value === "string");
  } catch {
    return [];
  }
}

function rememberDismissed(ref: string): string[] {
  const next = [ref, ...readDismissed().filter((value) => value !== ref)].slice(
    0,
    DISMISSED_LIMIT,
  );
  try {
    localStorage.setItem(DISMISSED_INCIDENTS, JSON.stringify(next));
  } catch {
  }
  return next;
}

const DEFAULT_RANGE: RangeId = "7d";

export default function Activity() {
  const navigate = useNavigate();
  const {
    values: urlValues,
    searchDraft,
    setSearchDraft,
    appliedSearch,
    setFilter,
    setFilters,
  } = useUrlFilterState({
    defaults: { range: DEFAULT_RANGE, q: "", provider: "" },
    searchKey: "q",
    sanitize: {
      range: (raw) => (RANGES.some((item) => item.id === raw) ? (raw as RangeId) : DEFAULT_RANGE),
    },
  });
  const rangeId = urlValues.range as RangeId;
  const providerFilter = urlValues.provider;
  const queryFilter = appliedSearch.trim().toLowerCase();
  const [modelFilter, setModelFilter] = useState<string>("");
  const [keyFilter, setKeyFilter] = useState<string>("");
  const [teamFilter, setTeamFilter] = useState<string | null>(null);
  const [errorsOnly, setErrorsOnly] = useState(false);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(25);
  const [dismissedIncidents, setDismissedIncidents] = useState<string[]>(readDismissed);
  const logRef = useRef<HTMLDivElement>(null);
  const autoOpenedQuery = useRef<string>("");

  const spec = rangeOf(rangeId);

  const teams = useTeams();
  const teamParam = teamFilter ?? undefined;
  const usage = useUsage(200, spec.hours, teamParam);
  const summary = useUsageSummary(spec.hours, teamParam);
  const compression = useCompressionStats(spec.hours, teamParam);
  const isAdmin = useIsAdmin();
  const keys = useKeys(isAdmin);
  const ever = useUsage(1);
  const live = useLiveUsage(200, teamParam);
  const connections = useConnections(isAdmin);
  const models = useModels();
  const quotas = useAccountQuotas(isAdmin);

  const providerIds = useMemo(() => {
    const seen = isAdmin
      ? (connections.data ?? []).filter((c) => c.is_active).map((c) => c.provider)
      : (live.data ?? []).map((event) => event.provider);
    return [...new Set(seen)].sort();
  }, [isAdmin, connections.data, live.data]);
  const keyNames = useMemo(
    () => new Map((keys.data ?? []).map((k) => [k.id, k.name ?? "—"] as const)),
    [keys.data],
  );
  const providerById = useMemo(
    () => new Map((connections.data ?? []).map((c) => [c.id, c.name ?? c.provider] as const)),
    [connections.data],
  );
  const providerOf = useCallback(
    (row: UsageEvent) =>
      (row.connection_id ? providerById.get(row.connection_id) : undefined) ?? row.provider,
    [providerById],
  );

  const events = usage.data ?? [];
  const failedEvents = useMemo(() => events.filter(isFailure), [events]);
  const enriched = useMemo(
    () =>
      events.map((e) => ({
        ...e,
        requested: requestedRefOf(e),
        routedTo: routedTargetOf(e, models.data),
        sameAs: sameAsRef(e, models.data),
      })),
    [events, models.data],
  );
  const logRows = useMemo(
    () =>
      enriched.filter(
        (e) =>
          (!errorsOnly || isFailure(e)) &&
          (!providerFilter || providerOf(e) === providerFilter || e.provider === providerFilter) &&
          (!modelFilter ||
            e.requested === modelFilter ||
            e.routedTo === modelFilter ||
            modelRefFor(e.provider, e.model, models.data) === modelFilter) &&
          (!keyFilter || e.key_id === keyFilter) &&
          (!queryFilter ||
            [
              e.request_id ?? "",
              e.model,
              e.requested,
              e.routedTo,
              e.provider,
              providerOf(e),
              e.error ?? "",
              e.key_id ?? "",
            ].some((field) => field.toLowerCase().includes(queryFilter))),
      ),
    [enriched, errorsOnly, providerFilter, providerOf, modelFilter, models.data, keyFilter, queryFilter],
  );
  useEffect(() => {
    const exactQuery = urlValues.q.trim().toLowerCase();
    if (!exactQuery) {
      autoOpenedQuery.current = "";
      return;
    }
    if (autoOpenedQuery.current === exactQuery) return;
    const exact = logRows.find(
      (row) => row.id !== null && row.request_id?.toLowerCase() === exactQuery,
    );
    if (exact && exact.id !== null) {
      autoOpenedQuery.current = exactQuery;
      setSelectedId(exact.id);
    }
  }, [urlValues.q, logRows]);
  const selectedRow = logRows.find((e) => e.id !== null && e.id === selectedId) ?? null;
  const selectedIndex =
    selectedId === null ? -1 : logRows.findIndex((row) => row.id !== null && row.id === selectedId);
  const pageCount = Math.max(1, Math.ceil(logRows.length / pageSize));
  const currentPage = Math.min(page, pageCount);
  const stepSelected = (delta: -1 | 1) => {
    if (selectedIndex < 0) return;
    const nextIndex = selectedIndex + delta;
    const target = logRows[nextIndex];
    if (!target || target.id === null) return;
    setSelectedId(target.id);
    setPage(Math.floor(nextIndex / pageSize) + 1);
  };

  const providerOptions = useMemo(() => {
    const seen = new Set<string>();
    for (const event of events) {
      const provider = providerOf(event);
      if (provider) seen.add(provider);
    }
    return [...seen].sort();
  }, [events, providerOf]);
  const modelOptions = useMemo(() => {
    const agg = new Map<string, { ref: string; requests: number }>();
    for (const row of summary.data ?? []) {
      const ref = routedTargetOf(row, models.data) || modelRefFor(row.provider, row.model, models.data);
      const entry = agg.get(ref);
      if (entry) entry.requests += row.requests;
      else agg.set(ref, { ref, requests: row.requests });
    }
    for (const event of enriched) {
      if (event.requested && !agg.has(event.requested)) {
        agg.set(event.requested, { ref: event.requested, requests: 0 });
      }
      if (event.routedTo && !agg.has(event.routedTo)) {
        agg.set(event.routedTo, { ref: event.routedTo, requests: 0 });
      }
    }
    return [...agg.values()].sort((a, b) => b.requests - a.requests || a.ref.localeCompare(b.ref));
  }, [summary.data, enriched, models.data]);

  const incident: Incident | null = incidentOf(summary.data ?? []);
  const incidentRef = incident ? modelRefFor(incident.provider, incident.model, models.data) : null;
  const incidentFailures = useMemo(
    () =>
      incidentRef
        ? events.filter(
            (e) => isFailure(e) && modelRefFor(e.provider, e.model, models.data) === incidentRef,
          )
        : [],
    [events, incidentRef, models.data],
  );
  const dominant = incidentRef ? dominantStatus(incidentFailures) : null;
  const showIncident =
    incident !== null && incidentRef !== null && !dismissedIncidents.includes(incidentRef);
  const providerKnown = incident !== null && incident.provider !== "";
  const incidentConnectionId = useMemo(() => {
    if (!incident || !providerKnown) return null;
    const fromEvent = incidentFailures.find((e) => e.connection_id)?.connection_id;
    if (fromEvent) return fromEvent;
    const matching = (connections.data ?? []).filter((c) => c.provider === incident.provider);
    const degradedMatch = matching.find(
      (c) => c.backoff_level > 0 || (c.is_active && Boolean(c.last_error?.trim())),
    );
    if (degradedMatch) return degradedMatch.id;
    return matching.length === 1 ? (matching[0]?.id ?? null) : null;
  }, [incident, providerKnown, incidentFailures, connections.data]);

  const degradedConnections = useMemo(
    () =>
      (connections.data ?? []).filter(
        (c) => c.backoff_level > 0 || (c.is_active && Boolean(c.last_error?.trim())),
      ),
    [connections.data],
  );

  const onboard = ever.isSuccess && (ever.data?.length ?? 0) === 0;
  const showPanels = !onboard;
  const baseUrl = `${window.location.origin}/v1`;

  const filtersActive =
    errorsOnly ||
    providerFilter !== "" ||
    modelFilter !== "" ||
    keyFilter !== "" ||
    teamFilter !== null ||
    searchDraft.trim() !== "";

  useEffect(
    () => setPage(1),
    [rangeId, errorsOnly, providerFilter, modelFilter, keyFilter, teamFilter, queryFilter, pageSize],
  );

  const showFailures = () => {
    setErrorsOnly(true);
    setFilter("provider", null, { replace: true });
    setModelFilter(incidentRef ?? "");
    setKeyFilter("");
    setSelectedId(null);
    requestAnimationFrame(() => logRef.current?.scrollIntoView({ block: "start" }));
  };
  const clearFilters = () => {
    setTeamFilter(null);
    setErrorsOnly(false);
    setSearchDraft("");
    setFilters({ provider: null, q: null }, true);
    setModelFilter("");
    setKeyFilter("");
    setSelectedId(null);
  };

  return (
    <div>
      <PageHeader
        title="Activity"
        subtitle="Inspect recent requests and trace how each one reached its provider."
        actions={
          <>
            <LiveStamp
              at={usage.dataUpdatedAt}
              waiting={onboard}
              error={usage.isError}
              errorLabel="Request log unavailable"
            />
            <Segmented
              options={RANGES.map((r) => ({ id: r.id, label: r.id }))}
              value={rangeId}
              onChange={(id) => {
                setFilter("range", id, { replace: true });
                setSelectedId(null);
              }}
              ariaLabel="time range"
            />
          </>
        }
      />

      {compression.data && compression.data.requests > 0 ? (
        <p className="mb-5 text-caption text-muted">
          Compression saved ~{compact(compression.data.rtk_saved_tokens_estimate)} tokens across{" "}
          {compact(compression.data.requests)} requests
          {compression.data.rtk_before > 0
            ? ` (${pct((compression.data.rtk_saved * 100) / compression.data.rtk_before)} of tool-result bytes removed)`
            : ""}
          {isAdmin ? (
            <>
              {" · "}
              <Link to="/compression" className="underline-offset-2 hover:text-fg hover:underline">
                Compression
              </Link>
            </>
          ) : null}
        </p>
      ) : null}

      {incident && showPanels && showIncident ? (
        <div className="mb-5">
          <AlertBanner
            title={`${incidentRef ?? incident.model} is failing`}
            onDismiss={() => {
              if (incidentRef) setDismissedIncidents(rememberDismissed(incidentRef));
            }}
            actions={
              <>
                <Button variant="primary" onClick={showFailures}>
                  Show failing requests
                </Button>
                {providerKnown ? (
                  <Button
                    variant="quiet"
                    onClick={() =>
                      navigate(
                        incidentConnectionId
                          ? `/providers?inspect=${encodeURIComponent(incidentConnectionId)}`
                          : "/providers",
                      )
                    }
                  >
                    Open providers
                  </Button>
                ) : null}
              </>
            }
          >
            <p className="tnum">
              {incident.errors} of its {incident.requests} requests{" "}
              {dominant !== null ? `returned ${dominant} ${statusText(dominant)}` : "failed"} (
              {pct(incident.rate * 100)}).
            </p>
            <p className="mt-1 text-faint">
              {providerKnown
                ? "Check the provider connection."
                : "No provider was recorded for these requests, so they failed before dispatch. Check the model id clients send and that a connection serves it."}
            </p>
          </AlertBanner>
        </div>
      ) : null}

      {isAdmin && showPanels && degradedConnections.length > 0 ? (
        <div className="mb-5">
          <AlertBanner
            tone="warn"
            title="Upstream health"
          >
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="mr-1 text-muted tnum">
                {degradedConnections.length}{" "}
                {degradedConnections.length === 1 ? "connection degraded" : "connections degraded"}
              </span>
              {degradedConnections.map((c) => {
                const label = c.name ? `${c.name} (${c.provider})` : c.provider;
                return (
                  <Link
                    key={c.id}
                    to={`/providers?inspect=${encodeURIComponent(c.id)}`}
                    title={c.last_error ?? undefined}
                    className="inline-flex items-center gap-1.5 rounded-full border border-[var(--color-warn-line)] bg-surface px-2.5 py-1 text-caption font-medium text-fg transition-colors hover:border-[var(--color-warn)]"
                  >
                    <span className="max-w-[180px] truncate">{label}</span>
                    {c.backoff_level > 0 ? (
                      <Badge tone="warn">
                        <span className="font-mono tnum">backoff {c.backoff_level}</span>
                      </Badge>
                    ) : (
                      <Badge tone="neg">error</Badge>
                    )}
                    <span aria-hidden className="text-faint">
                      →
                    </span>
                  </Link>
                );
              })}
            </div>
          </AlertBanner>
        </div>
      ) : null}

      {onboard ? <Onboarding baseUrl={baseUrl} canAdmin={isAdmin} /> : null}

      {showPanels ? (
        <div className="space-y-5">
          {summary.isError ? (
            <ErrorNote title="Could not load activity totals" error={summary.error} onRetry={() => void summary.refetch()} />
          ) : (
            <ActivitySummary rows={summary.data} range={rangeId} />
          )}

          {isAdmin && (quotas.data ?? []).some(hasLimit) ? (
            <Card className="px-5 py-3">
              <QuotaTotalLine
                quotas={quotas.data ?? []}
                connections={connections.data ?? []}
              />
            </Card>
          ) : null}

          <Card>
            <div ref={logRef} className="scroll-mt-4" />
            <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 px-5 pb-1 pt-4">
              <div className="flex flex-wrap items-baseline gap-2">
                <Heading level={2}>Requests</Heading>
                <span className="text-small text-faint tnum">
                  {usage.isSuccess ? `Latest ${events.length.toLocaleString()} in range` : ""}
                </span>
              </div>
              <span className="text-small text-faint">
                Select a request to inspect it
              </span>
            </div>

            <div className="flex flex-col gap-2 px-5 py-3 min-[1100px]:flex-row min-[1100px]:items-center">
              <div className="flex shrink-0 items-center gap-2">
                <FilterChip
                  on={errorsOnly}
                  bad={failedEvents.length > 0}
                  onClick={() => {
                    setErrorsOnly((v) => !v);
                    setSelectedId(null);
                  }}
                >
                  Failures <span className="tnum">{failedEvents.length}</span>
                </FilterChip>
              </div>
              <Divider vertical className="hidden min-[1100px]:block" />
              <div className="flex min-w-0 flex-1 flex-wrap gap-2">
                <div className="relative w-[220px] max-[520px]:w-full">
                  <MagnifyingGlassIcon
                    size={14}
                    aria-hidden
                    className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted"
                  />
                  <input
                    data-search-input
                    type="search"
                    value={searchDraft}
                    onChange={(e) => {
                      setSearchDraft(e.target.value);
                      setSelectedId(null);
                    }}
                    placeholder="Filter by trace ID, model…"
                    aria-label="Filter requests by trace ID, model, or provider"
                    className="h-9 w-full rounded-[var(--radius-control)] border border-line bg-surface pl-8 pr-3 text-small text-fg placeholder:text-faint focus:border-[var(--color-accent)] focus:outline-none"
                  />
                </div>
                {providerOptions.length > 1 || providerFilter ? (
                  <div className="w-[168px] max-[520px]:w-full">
                    <Select
                      ariaLabel="filter by provider"
                      value={providerFilter}
                      onChange={(v) => {
                        setFilter("provider", v || null, { replace: true });
                        setSelectedId(null);
                      }}
                      className="w-full"
                    >
                      <option value="">All providers</option>
                      {providerFilter && !providerOptions.includes(providerFilter) ? (
                        <option value={providerFilter}>{providerFilter}</option>
                      ) : null}
                      {providerOptions.map((provider) => (
                        <option key={provider} value={provider}>
                          {provider}
                        </option>
                      ))}
                    </Select>
                  </div>
                ) : null}
                {modelOptions.length > 1 ? (
                  <div className="w-[196px] max-[520px]:w-full">
                    <Select
                      ariaLabel="filter by model"
                      value={modelFilter}
                      onChange={(v) => {
                        setModelFilter(v);
                        setSelectedId(null);
                      }}
                      className="w-full"
                    >
                      <option value="">All models</option>
                      {modelOptions.map((m) => (
                        <option key={m.ref} value={m.ref}>
                          {m.ref}
                        </option>
                      ))}
                    </Select>
                  </div>
                ) : null}
                {isAdmin ? (
                  <div className="w-[168px] max-[520px]:w-full">
                    <Select
                      ariaLabel="filter by key"
                      value={keyFilter}
                      onChange={(v) => {
                        setKeyFilter(v);
                        setSelectedId(null);
                      }}
                      className="w-full"
                    >
                      <option value="">All keys</option>
                      {(keys.data ?? []).map((k) => (
                        <option key={k.id} value={k.id}>
                          {k.name ?? k.id.slice(0, 8)}
                        </option>
                      ))}
                    </Select>
                  </div>
                ) : null}
                {(teams.data ?? []).length > 0 ? (
                  <div className="w-[168px] max-[520px]:w-full">
                    <Select
                      ariaLabel="filter by team"
                      value={teamFilter ?? ""}
                      onChange={(v) => {
                        setTeamFilter(v || null);
                        setSelectedId(null);
                      }}
                      className="w-full"
                    >
                      <option value="">{isAdmin ? "All teams" : "My teams"}</option>
                      {(teams.data ?? []).map((team) => (
                        <option key={team.id} value={team.id}>
                          {team.name}
                        </option>
                      ))}
                    </Select>
                  </div>
                ) : null}
              </div>
              {filtersActive ? (
                <Button variant="quiet" onClick={clearFilters}>
                  Clear
                </Button>
              ) : null}
            </div>

            <div className="border-t border-line">
              {usage.isError ? (
                <div className="p-5">
                  <ErrorNote error={usage.error} onRetry={() => void usage.refetch()} />
                </div>
              ) : usage.isLoading && !usage.data ? (
                <div className="px-1">
                  <RequestLog
                    rows={[]}
                    page={1}
                    size={pageSize}
                    onPage={setPage}
                    onSize={setPageSize}
                    selectedId={null}
                    onSelect={() => {}}
                    loading
                    empty=""
                    providerOf={providerOf}
                    keyNames={keyNames}
                  />
                </div>
              ) : events.length === 0 ? (
                <EmptyState>
                  No requests in this window.
                  {rangeId !== "30d" ? (
                    <div className="mt-3">
                      <Button variant="quiet" onClick={() => setFilter("range", "30d", { replace: true })}>
                        Widen to 30d
                      </Button>
                    </div>
                  ) : null}
                </EmptyState>
              ) : logRows.length === 0 ? (
                <EmptyState>
                  No loaded requests match these filters.
                  {errorsOnly && failedEvents.length === 0
                    ? " The failures shown above are older than the latest loaded requests."
                    : ""}
                  <div className="mt-3">
                    <Button variant="quiet" onClick={clearFilters}>
                      Clear filters
                    </Button>
                  </div>
                </EmptyState>
              ) : (
                <RequestLog
                  rows={logRows}
                  page={currentPage}
                  size={pageSize}
                  onPage={setPage}
                  onSize={setPageSize}
                  selectedId={selectedRow?.id ?? null}
                  onSelect={(row) => {
                    if (row.id !== null) setSelectedId(row.id);
                  }}
                  empty="No requests in this window."
                  providerOf={providerOf}
                  keyNames={keyNames}
                  canDelete={isAdmin}
                  onDeleted={(row) => {
                    if (row.id !== null && row.id === selectedId) setSelectedId(null);
                  }}
                />
              )}
            </div>
          </Card>

          {live.isError ? (
            <ErrorNote title="Could not load live routing" error={live.error} onRetry={() => void live.refetch()} />
          ) : (
            <LiveRoutingCard
              events={live.data ?? []}
              providers={providerIds}
              loading={live.isLoading}
            />
          )}

          {selectedRow ? (
            <RequestDetailDialog
              row={selectedRow}
              baseUrl={baseUrl}
              keyNames={keyNames}
              providerName={providerOf(selectedRow)}
              onClose={() => setSelectedId(null)}
              onPrev={selectedIndex > 0 ? () => stepSelected(-1) : null}
              onNext={
                selectedIndex >= 0 && selectedIndex < logRows.length - 1
                  ? () => stepSelected(1)
                  : null
              }
              positionLabel={
                selectedIndex >= 0 ? `${selectedIndex + 1} / ${logRows.length}` : undefined
              }
            />
          ) : null}
        </div>
      ) : null}
    </div>
  );
}


function isFailure(row: UsageEvent): boolean {
  return row.status >= 400 || row.error !== null;
}

function dominantStatus(rows: UsageEvent[]): number | null {
  if (rows.length === 0) return null;
  const counts = new Map<number, number>();
  for (const row of rows) {
    const status = row.status || 0;
    counts.set(status, (counts.get(status) ?? 0) + 1);
  }
  let best: number | null = null;
  let bestCount = 0;
  for (const [status, count] of counts) {
    if (count > bestCount) {
      best = status;
      bestCount = count;
    }
  }
  return best && best >= 400 ? best : null;
}
