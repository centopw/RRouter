import { useMemo, useState } from "react";
import { CaretDown } from "@phosphor-icons/react";
import { Link } from "react-router-dom";
import { Tile } from "../../components/molecules/Tile";
import { ProviderLogo } from "../../components/provider-icon";
import {
  Button,
  CopyIconButton,
  Dot,
  Segmented,
  Select,
  Toggle,
} from "../../components/ui";
import { ago, ms, when } from "../../lib/format";
import { useModelProviders } from "../../lib/queries";
import {
  authModeLabel,
  compactEndpoint,
  filterUsableModels,
  modelKey,
  modelStatus,
  partitionModels,
  withProviderLabels,
  type FreeModel,
  type ModelFilter,
} from "../../lib/free-mode-model";

function StatusLine({ row, rowError }: { row: FreeModel; rowError: string | null }) {
  const status = modelStatus(row);
  const probe = row.probe;
  const detail = rowError ?? status.detail;
  return (
    <div className="min-w-0 text-small">
      <p className="flex flex-wrap items-center gap-x-2 tnum" title={probe && probe.at > 0 ? when(probe.at) : undefined}>
        <Dot tone={rowError ? "neg" : status.tone} className="shrink-0" />
        <span className="font-medium first-letter:uppercase">{rowError ? "Test failed" : status.label}</span>
        {probe && !rowError ? (
          <span className="text-muted">
            {[probe.ok ? ms(probe.latency_ms) : null, probe.at > 0 ? ago(probe.at) : null].filter(Boolean).join(", ")}
          </span>
        ) : null}
      </p>
      {detail ? <p className="mt-0.5 line-clamp-2 text-muted [overflow-wrap:anywhere]" title={detail}>{detail}</p> : null}
      {status.showAddKeyLink ? (
        <Link to={`/providers?add=${encodeURIComponent(row.provider)}`} className="inline-flex max-sm:min-h-11 items-center font-semibold text-accent-text">
          Add a key for {row.provider_display}
        </Link>
      ) : null}
    </div>
  );
}

export function ModelsSection({
  models,
  refreshing,
  onToggleModel,
  isRowTogglePending,
  onProbeModel,
  isRowProbing,
  errorForRow,
  onRefresh,
}: {
  models: FreeModel[];
  refreshing: boolean;
  onToggleModel: (row: FreeModel, enabled: boolean) => void;
  isRowTogglePending: (provider: string, model: string) => boolean;
  onProbeModel: (row: FreeModel) => void;
  isRowProbing: (provider: string, model: string) => boolean;
  errorForRow: (provider: string, model: string) => string | null;
  onRefresh: () => void;
}) {
  const [filter, setFilter] = useState<ModelFilter>("all");
  const [providerFilter, setProviderFilter] = useState<string | null>(null);

  const providers = useModelProviders();
  const labeled = useMemo(() => withProviderLabels(models, providers.data), [models, providers.data]);
  const buckets = useMemo(() => partitionModels(labeled), [labeled]);

  const activeProvider =
    providerFilter !== null && buckets.providers.some((entry) => entry.id === providerFilter)
      ? providerFilter
      : null;

  const activeFilter: ModelFilter =
    filter === "needs_key" && buckets.counts.needs_key === 0
      ? "all"
      : filter === "off" && buckets.counts.off === 0
        ? "all"
        : filter;

  const visible = useMemo(
    () => filterUsableModels(buckets.usable, activeFilter, activeProvider),
    [buckets.usable, activeFilter, activeProvider],
  );

  const providerTarget = (row: FreeModel) =>
    row.has_account ? "/providers" : `/providers?add=${encodeURIComponent(row.provider)}`;

  const filters: Array<{ id: ModelFilter; label: string; count: number; always?: boolean }> = [
    { id: "all", label: "All", count: buckets.counts.all, always: true },
    { id: "working", label: "Working", count: buckets.counts.working, always: true },
    { id: "needs_key", label: "Needs a key", count: buckets.counts.needs_key },
    { id: "off", label: "Off", count: buckets.counts.off },
  ];

  return (
    <Tile
      title="Models"
      aside={
        <div className="flex flex-wrap items-center gap-2">
          <Segmented
            options={filters
              .filter((entry) => entry.always || entry.count > 0)
              .map((entry) => ({ id: entry.id, label: `${entry.label} ${entry.count}` }))}
            value={activeFilter}
            onChange={setFilter}
            ariaLabel="Filter free models"
          />
          {buckets.providers.length > 1 ? (
            <div className="w-[190px]">
              <Select
                className="h-11"
                value={activeProvider ?? ""}
                onChange={(next) => setProviderFilter(next || null)}
                ariaLabel="Filter by provider"
              >
                <option value="">Every provider</option>
                {buckets.providers.map((entry) => (
                  <option key={entry.id} value={entry.id}>
                    {`${entry.display} (${entry.count})`}
                  </option>
                ))}
              </Select>
            </div>
          ) : null}
        </div>
      }
    >
      {visible.length === 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-3">
          <p className="text-body text-muted">
            {buckets.usable.length === 0 ? "No free models found yet." : "No free models match this filter."}
          </p>
          {buckets.usable.length === 0 ? (
            <Button variant="secondary" loading={refreshing} onClick={onRefresh}>Look for models</Button>
          ) : (
            <Button
              variant="secondary"
              onClick={() => {
                setFilter("all");
                setProviderFilter(null);
              }}
            >
              Show all
            </Button>
          )}
        </div>
      ) : (
        <ul className="grid grid-cols-1 gap-5 pt-1">
          {visible.map((row) => {
            const probing = isRowProbing(row.provider, row.model);
            return (
              <li key={modelKey(row)} className="flex flex-wrap items-center gap-x-4 gap-y-2.5">
                <ProviderLogo provider={row.provider} />
                <div className="min-w-0 flex-1 basis-[calc(100%-54px)] md:basis-[180px]">
                  <p className="flex min-w-0 items-center gap-1">
                    <Link
                      to={`/models?q=${encodeURIComponent(row.model)}&status=all`}
                      className="truncate font-mono text-small font-medium text-fg hover:underline"
                      title={row.endpoint ? `${row.model} at ${compactEndpoint(row.endpoint)}` : row.model}
                    >
                      {row.model}
                    </Link>
                    <CopyIconButton value={row.ref} label={`Copy ${row.ref}`} className="shrink-0" />
                  </p>
                  <p className="truncate text-small text-muted">
                    <Link to={providerTarget(row)} className="inline-flex max-sm:-my-2 max-sm:min-h-11 items-center hover:underline">{row.provider_display}</Link>, {authModeLabel(row)}
                  </p>
                </div>
                <div className="min-w-0 flex-1 md:w-[38%] md:flex-none">
                  <StatusLine row={row} rowError={errorForRow(row.provider, row.model)} />
                </div>
                <div className="flex shrink-0 items-center gap-3">
                  <Button
                    variant="secondary"
                    loading={probing}
                    onClick={() => onProbeModel(row)}
                    ariaLabel={`Test ${row.model}`}
                    pendingLabel="Testing…"
                  >
                    Test
                  </Button>
                  <Toggle
                    checked={row.enabled}
                    disabled={isRowTogglePending(row.provider, row.model)}
                    onChange={(next) => onToggleModel(row, next)}
                    label={`Use ${row.model} on ${row.provider_display}`}
                  />
                </div>
              </li>
            );
          })}
        </ul>
      )}

      {buckets.unusable.length > 0 ? (
        <details className="group mt-5">
          <summary className="flex w-fit max-sm:min-h-11 cursor-pointer list-none items-center gap-2 rounded-md text-small font-medium text-muted hover:text-fg">
            <CaretDown size={14} aria-hidden className="transition-transform group-open:rotate-180" />
            {buckets.unusable.length === 1 ? "1 model does not work here" : `${buckets.unusable.length} models do not work here`}
          </summary>
          <ul className="mt-3 grid gap-2 text-small text-muted">
            {buckets.unusable.map((row) => (
              <li key={modelKey(row)}>
                <span className="font-mono text-fg">{row.model}</span> on {row.provider_display}:{" "}
                {row.unusable_reason ?? "it uses a protocol RRouter does not support."}
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </Tile>
  );
}
