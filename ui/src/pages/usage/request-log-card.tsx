import { useCallback, useEffect, useMemo, useState } from "react";
import { MagnifyingGlassIcon } from "@phosphor-icons/react";
import {
  Button,
  Card,
  EmptyState,
  ErrorNote,
  FilterChip,
  Heading,
} from "../../components/ui";
import { useConnections, useIsAdmin, useKeys, useModels, useUsage } from "../../lib/queries";
import { requestedRefOf, routedTargetOf, sameAsRef } from "../../lib/model-ref";
import type { UsageEvent } from "../../lib/api";
import { RequestDetailDialog, RequestLog, type LogRow } from "../activity/request-log";

const LOG_PAGE_SIZE = 10;

function isFailure(row: UsageEvent): boolean {
  return row.status >= 400 || row.error !== null;
}

export function OverviewRequestLog({
  hours,
  rangeLabel,
  providerFilter,
  query,
  searchDraft,
  onSearch,
  onWidenRange,
}: {
  hours: number | null;
  rangeLabel: string;
  providerFilter: string;
  query: string;
  searchDraft: string;
  onSearch: (value: string) => void;
  onWidenRange: () => void;
}) {
  const isAdmin = useIsAdmin();
  const usage = useUsage(200, hours ?? undefined);
  const models = useModels();
  const connections = useConnections(isAdmin);
  const keys = useKeys(isAdmin);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(LOG_PAGE_SIZE);
  const [errorsOnly, setErrorsOnly] = useState(false);

  const providerById = useMemo(
    () => new Map((connections.data ?? []).map((c) => [c.id, c.name ?? c.provider] as const)),
    [connections.data],
  );
  const providerOf = useCallback(
    (row: UsageEvent) =>
      (row.connection_id ? providerById.get(row.connection_id) : undefined) ?? row.provider,
    [providerById],
  );
  const keyNames = useMemo(
    () => new Map((keys.data ?? []).map((k) => [k.id, k.name ?? "—"] as const)),
    [keys.data],
  );

  const events = usage.data ?? [];
  const failedEvents = useMemo(() => events.filter(isFailure), [events]);
  const queryFilter = query.trim().toLowerCase();
  const logRows = useMemo<LogRow[]>(
    () =>
      events
        .map((e) => ({
          ...e,
          requested: requestedRefOf(e),
          routedTo: routedTargetOf(e, models.data),
          sameAs: sameAsRef(e, models.data),
        }))
        .filter(
          (e) =>
            (!errorsOnly || isFailure(e)) &&
            (!providerFilter || providerOf(e) === providerFilter || e.provider === providerFilter) &&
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
    [events, errorsOnly, providerFilter, providerOf, queryFilter, models.data],
  );

  useEffect(() => {
    setPage(1);
  }, [hours, errorsOnly, providerFilter, queryFilter, pageSize]);

  const pageCount = Math.max(1, Math.ceil(logRows.length / pageSize));
  const currentPage = Math.min(page, pageCount);
  const selectedRow = logRows.find((e) => e.id !== null && e.id === selectedId) ?? null;
  const selectedIndex =
    selectedId === null ? -1 : logRows.findIndex((row) => row.id !== null && row.id === selectedId);
  const stepSelected = (delta: -1 | 1) => {
    if (selectedIndex < 0) return;
    const nextIndex = selectedIndex + delta;
    const target = logRows[nextIndex];
    if (!target || target.id === null) return;
    setSelectedId(target.id);
    setPage(Math.floor(nextIndex / pageSize) + 1);
  };

  const baseUrl = `${window.location.origin}/v1`;
  const clearFilters = () => {
    setErrorsOnly(false);
    onSearch("");
    setSelectedId(null);
  };
  const filtersActive = errorsOnly || query.trim() !== "" || providerFilter !== "";

  return (
    <Card className="overflow-hidden">
      <div className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-1 px-4 pb-1 pt-4">
        <div className="flex flex-wrap items-baseline gap-2">
          <Heading level={2}>Requests</Heading>
          <span className="text-small text-faint tnum">
            {usage.isSuccess ? `Latest ${logRows.length.toLocaleString()} in the last ${rangeLabel}` : ""}
          </span>
        </div>
        <span className="text-small text-faint">Select a request to inspect it</span>
      </div>

      <div className="flex flex-col gap-2 px-4 py-3 min-[900px]:flex-row min-[900px]:items-center">
        <FilterChip
          on={errorsOnly}
          bad={failedEvents.length > 0}
          onClick={() => {
            setErrorsOnly((v) => !v);
            setSelectedId(null);
          }}
        >
          Failures <span className="tnum">{failedEvents.filter((e) =>
            !providerFilter || providerOf(e) === providerFilter || e.provider === providerFilter,
          ).length}</span>
        </FilterChip>
        <div className="relative min-w-0 flex-1">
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
              onSearch(e.target.value);
              setSelectedId(null);
            }}
            placeholder="Filter by trace ID, model…"
            aria-label="Filter requests by trace ID, model, or provider"
            className="h-9 w-full rounded-[var(--radius-control)] border border-line bg-surface pl-8 pr-3 text-small text-fg placeholder:text-faint focus:border-[var(--color-accent)] focus:outline-none"
          />
        </div>
      </div>

      {usage.isError ? (
        <div className="px-4 pb-4">
          <ErrorNote
            title="Could not load the request log"
            error={usage.error}
            onRetry={() => void usage.refetch()}
          />
        </div>
      ) : (
        <div className="px-1 pb-1 sm:px-0">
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
            loading={usage.isLoading}
            empty={
              <EmptyState>
                No requests in this window.
                {filtersActive ? (
                  <div className="mt-3">
                    <Button variant="quiet" onClick={clearFilters}>
                      Clear filters
                    </Button>
                  </div>
                ) : rangeLabel !== "30d" ? (
                  <div className="mt-3">
                    <Button variant="quiet" onClick={onWidenRange}>
                      Widen to 30d
                    </Button>
                  </div>
                ) : null}
              </EmptyState>
            }
            providerOf={providerOf}
            keyNames={keyNames}
            canDelete={isAdmin}
            onDeleted={(row) => {
              if (row.id !== null && row.id === selectedId) setSelectedId(null);
            }}
          />
        </div>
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
    </Card>
  );
}
