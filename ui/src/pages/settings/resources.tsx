import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import { BleedArea } from "../../components/charts";
import { Tile, TileGrid } from "../../components/molecules/Tile";
import { AlertBanner, ErrorNote, Meter, PageHeader } from "../../components/ui";
import { ApiError } from "../../lib/api";
import { useSystemResources } from "../../lib/queries";
import { usePageVisible } from "../../lib/use-page-visible";
import {
  UNAVAILABLE,
  bytes,
  count,
  coverageNotes,
  cpuFootnote,
  cpuHeadline,
  cpuSeries,
  databaseName,
  databasePlacement,
  historyNote,
  historySeries,
  memoryFootnote,
  memoryHeadline,
  networkFootnote,
  networkHeadline,
  rankedTables,
  rate,
  resourceFacts,
  resourceWarnings,
  sampledLine,
  storageFolderLine,
  storageFootnote,
  storageHeadline,
  type Headline,
  type SeriesPoint,
} from "./resources-model";

const HISTORY_LABEL = "Last hour";

function FigureTile({
  title,
  headline,
  footnote,
  series,
  color,
  chartLabel,
  emptyHistory,
  children,
}: {
  title: string;
  headline: Headline;
  footnote: string | null;
  series: SeriesPoint[] | null;
  color?: string;
  chartLabel?: string;
  emptyHistory?: string | null;
  children?: ReactNode;
}) {
  const line = series && series.length > 1 ? series : null;
  return (
    <Tile
      title={title}
      aside={line ? HISTORY_LABEL : null}
      span="col-span-12 min-[760px]:col-span-6 min-[1180px]:col-span-3"
      className="relative min-h-[248px]"
    >
      {headline.value === UNAVAILABLE ? (
        <p className="text-body font-semibold text-muted">{UNAVAILABLE}</p>
      ) : (
        <>
          <p className="flex min-w-0 items-baseline gap-1.5">
            <span className="truncate text-display font-bold tnum max-sm:text-[26px]">{headline.value}</span>
          </p>
          <p className="text-small text-muted">{headline.limit}</p>
        </>
      )}
      {headline.percent !== null ? (
        <Meter percent={headline.percent} label={`${title} in use of its limit`} className="mb-1 mt-3" />
      ) : null}
      {footnote ? <p className="mt-2 text-small text-muted [overflow-wrap:anywhere]">{footnote}</p> : null}
      {children}
      <div aria-hidden className="mt-auto h-24" />
      {line && color && chartLabel ? <BleedArea points={line} color={color} label={chartLabel} /> : null}
      {emptyHistory ? <p className="absolute inset-x-[22px] bottom-4 text-small text-faint">{emptyHistory}</p> : null}
    </Tile>
  );
}

function Fact({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex min-h-9 items-baseline justify-between gap-3 border-t border-line py-2 first:border-t-0">
      <dt className="shrink-0 text-small text-muted">{label}</dt>
      <dd className="min-w-0 text-right text-small font-medium [overflow-wrap:anywhere]">{value}</dd>
    </div>
  );
}

export default function ResourcesSettings() {
  const visible = usePageVisible();
  const resources = useSystemResources(visible);
  const sample = resources.data;
  const warnings = resourceWarnings(sample);
  const notes = coverageNotes(sample);
  const history = sample?.history ?? null;
  const cpuLine = cpuSeries(history, sample?.cpu?.limit_cores);
  const memoryLine = historySeries(history, "memory_bytes", bytes);
  const networkLine = historySeries(history, "received_per_sec", rate);
  const noLine = historyNote(history) ?? "No reading for the last hour yet.";
  const ranked = rankedTables(sample?.storage?.database);
  const facts = resourceFacts(sample);
  const database = sample?.storage?.database;
  const folderLine = storageFolderLine(sample?.storage?.data_dir);
  const placement = databasePlacement(database?.backend);
  const forbidden = resources.error instanceof ApiError && resources.error.status === 403;

  return (
    <div className="flex flex-col gap-2.5">
      <PageHeader title="Resources" subtitle={sampledLine(sample)} />

      {forbidden ? (
        <AlertBanner tone="info" title="Only an admin can see this">
          What the gateway itself uses, and the size of its database, is shown to admins. Sign in with an admin
          account to read it.
        </AlertBanner>
      ) : null}

      {warnings.length > 0 ? (
        <AlertBanner
          tone="warn"
          title={warnings.length === 1 ? warnings[0]!.title : `${warnings.length} things need attention`}
        >
          <ul className="flex flex-col gap-2">
            {warnings.map((warning) => (
              <li key={warning.key}>
                {warnings.length === 1 ? null : <span className="font-semibold">{warning.title}. </span>}
                {warning.body}{" "}
                <span className="font-medium text-[var(--color-warn-ink)]">{warning.action}</span>
              </li>
            ))}
          </ul>
        </AlertBanner>
      ) : null}

      {resources.status === "pending" ? (
        <p role="status" className="px-1 py-6 text-small text-muted">
          Loading what this gateway uses…
        </p>
      ) : null}

      {resources.status === "error" && !forbidden ? (
        <ErrorNote
          title="Could not load what this gateway uses"
          error={resources.error}
          onRetry={() => void resources.refetch()}
        />
      ) : null}

      {!forbidden && sample ? (
        <TileGrid>
          <FigureTile
            title="CPU"
            headline={cpuHeadline(sample.cpu)}
            footnote={cpuFootnote(sample.cpu)}
            series={cpuLine}
            color="var(--color-series-1)"
            chartLabel="CPU used against its limit over the last hour"
            emptyHistory={cpuLine.length > 1 ? null : noLine}
          />
          <FigureTile
            title="Memory"
            headline={memoryHeadline(sample.memory)}
            footnote={memoryFootnote(sample.memory)}
            series={memoryLine}
            color="var(--color-series-2)"
            chartLabel="Memory used over the last hour"
            emptyHistory={memoryLine.length > 1 ? null : noLine}
          />
          <FigureTile
            title="Storage"
            headline={storageHeadline(sample.storage?.data_dir)}
            footnote={storageFootnote(sample.storage?.data_dir)}
            series={null}
          >
            {folderLine ? <p className="mt-3 text-small text-muted [overflow-wrap:anywhere]">{folderLine}</p> : null}
          </FigureTile>
          <FigureTile
            title="Network"
            headline={networkHeadline(sample.network)}
            footnote={networkFootnote(sample.network)}
            series={networkLine}
            color="var(--color-series-3)"
            chartLabel="Network received over the last hour"
            emptyHistory={networkLine.length > 1 ? null : noLine}
          />

          <Tile
            title="Database"
            aside={databaseName(database?.backend)}
            span="col-span-12 min-[1180px]:col-span-7"
            className="relative min-h-[280px]"
          >
            <p className="flex min-w-0 items-baseline gap-1.5">
              <span className="truncate text-display font-bold tnum max-sm:text-[26px]">
                {bytes(database?.total_bytes)}
              </span>
              <span className="text-small text-muted">in total</span>
            </p>
            {placement ? <p className="mt-1 text-small text-muted">{placement}</p> : null}
            {ranked.length > 0 ? (
              <>
                <div aria-hidden className="mt-4 flex items-center gap-3 text-small text-muted">
                  <span className="min-w-0 flex-1 truncate">Biggest tables</span>
                  <span className="hidden w-24 shrink-0 md:block" />
                  <span className="w-[74px] shrink-0 text-right">Size</span>
                  <span className="w-[52px] shrink-0 text-right">Rows</span>
                </div>
                <ul className="flex flex-col">
                  {ranked.map((table) => (
                    <li
                      key={table.key}
                      className="flex min-h-11 items-center gap-3 border-t border-line first:border-t-0"
                    >
                      <span className="min-w-0 flex-1 truncate text-body">{table.label}</span>
                      {table.share !== null ? (
                        <span className="hidden h-1.5 w-24 shrink-0 overflow-hidden rounded-full bg-surface-3 md:block">
                          <span
                            className="block h-full rounded-full bg-[var(--color-series-1)]"
                            style={{ width: `${table.share}%` }}
                          />
                        </span>
                      ) : null}
                      <span className="num w-[74px] shrink-0 text-right text-small font-medium">
                        {bytes(table.bytes)}
                      </span>
                      <span className="w-[52px] shrink-0 text-right text-small text-muted">{count(table.rows)}</span>
                    </li>
                  ))}
                </ul>
              </>
            ) : (
              <p className="mt-3 text-small text-muted">No table breakdown is available here.</p>
            )}
            <p className="mt-auto pt-4 text-small text-muted">
              How long each of these is kept is set under{" "}
              <Link
                to="/settings/runtime"
                className="inline-flex min-h-11 items-center font-medium text-accent-text underline underline-offset-2"
              >
                Settings › Runtime
              </Link>
              .
            </p>
          </Tile>

          <Tile title="Details" span="col-span-12 min-[1180px]:col-span-5">
            <dl className="grid">
              {facts.map((fact) => (
                <Fact key={fact.label} label={fact.label} value={fact.value} />
              ))}
            </dl>
          </Tile>
        </TileGrid>
      ) : null}

      {notes.length > 0 ? <p className="px-1 text-small text-muted">{notes.join(" ")}</p> : null}
    </div>
  );
}
