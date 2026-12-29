import { Link } from "react-router-dom";
import { SplitBar } from "../../components/charts";
import { HERO_PRIMARY, HERO_SECONDARY, HeroTile, StatTile, TileGrid } from "../../components/molecules/Tile";
import { ProviderIcon } from "../../components/provider-icon";
import type { Model } from "../../lib/api";
import type { ModelKpiSummary } from "./params";
import { isFree } from "../../lib/price";

const COLUMNS = 9;
const DOT_ROWS = 12;
const DOTS_PER_ROW = 2;

type ProviderCount = { provider: string; label: string; models: number };

export function modelsByProvider(models: Model[], labelOf: (provider: string) => string): ProviderCount[] {
  const counts = new Map<string, number>();
  for (const model of models) {
    if (model.enabled && model.available) counts.set(model.provider, (counts.get(model.provider) ?? 0) + 1);
  }
  return [...counts]
    .map(([provider, count]) => ({ provider, label: labelOf(provider), models: count }))
    .sort((a, b) => b.models - a.models);
}

function ProviderDots({ providers }: { providers: ProviderCount[] }) {
  const shown = providers.slice(0, COLUMNS).reverse();
  const perDot = Math.max(1, Math.ceil((providers[0]?.models ?? 0) / (DOT_ROWS * DOTS_PER_ROW)));
  return (
    <svg
      viewBox="330 0 350 236"
      preserveAspectRatio="xMaxYMid meet"
      className="h-full w-full"
      role="img"
      aria-label={`Models per provider: ${providers.map((row) => `${row.label} ${row.models}`).join(", ")}`}
    >
      {shown.map((row, column) => {
        const x = 648 - (shown.length - 1 - column) * 36;
        return (
          <g key={row.provider} data-tip={`${row.label}\n${row.models.toLocaleString()} models`}>
            <rect x={x - 17} y={14} width={34} height={212} fill="transparent" />
            {Array.from({ length: Math.ceil(row.models / perDot) }, (_, dot) => (
              <circle
                key={dot}
                cx={x + (dot % DOTS_PER_ROW ? 6 : -6)}
                cy={180 - Math.floor(dot / DOTS_PER_ROW) * 14}
                r={5.6}
                className="fill-tile-ink"
              />
            ))}
            <foreignObject x={x - 17} y={190} width={34} height={34}>
              <span className="grid size-[34px] place-items-center rounded-lg bg-tile-plate text-tile-ink">
                <ProviderIcon provider={row.provider} size={16} mono />
              </span>
            </foreignObject>
          </g>
        );
      })}
    </svg>
  );
}

export function ModelsOverview({ summary, models, labelOf, onFree }: {
  summary: ModelKpiSummary;
  models: Model[];
  labelOf: (provider: string) => string;
  onFree: () => void;
}) {
  const providers = modelsByProvider(models, labelOf);
  const free = models.filter((model) => isFree(model.cost)).length;
  const unpriced = models.filter((model) => !model.cost).length;
  const ready = summary.available;
  return (
    <TileGrid className="mb-2.5">
      <HeroTile
        tone="blue"
        title={`${ready.toLocaleString()} model${ready === 1 ? "" : "s"} ready`}
        detail={
          providers.length === 0
            ? "No connected provider serves a model right now."
            : `${providers.length} provider${providers.length === 1 ? " serves" : "s serve"} them. Taller stacks have more models.`
        }
        art={<ProviderDots providers={providers} />}
      >
        <Link to="/playground/chat" viewTransition className={HERO_PRIMARY}>Try a model</Link>
        {free > 0 ? (
          <button type="button" onClick={onFree} className={HERO_SECONDARY}>Show free models</button>
        ) : null}
      </HeroTile>
      <StatTile value={summary.total.toLocaleString()} label="models and names">
        <SplitBar
          parts={[
            { label: "Routed", value: summary.routed, color: "var(--color-pos-fill)" },
            { label: "Hidden", value: summary.hidden, color: "var(--tile-amber)" },
            { label: "Not in preset", value: summary.unrouted, color: "var(--color-series-1)" },
            { label: "Disabled", value: summary.disabled, color: "var(--color-series-6)" },
          ]}
        />
      </StatTile>
      <StatTile value={free.toLocaleString()} label={free === 1 ? "free model" : "free models"}>
        <SplitBar
          parts={[
            { label: "Free", value: free, color: "var(--color-pos-fill)" },
            { label: "Paid", value: models.length - free - unpriced, color: "var(--color-series-1)" },
            { label: "Price unknown", value: unpriced, color: "var(--color-series-6)" },
          ]}
        />
      </StatTile>
    </TileGrid>
  );
}
