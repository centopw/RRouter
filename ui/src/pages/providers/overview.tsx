import { BrandMark } from "../../components/brand-mark";
import { BleedArea, SplitBar } from "../../components/charts";
import { HERO_PRIMARY, HERO_SECONDARY, HeroTile, StatTile, Tile } from "../../components/molecules/Tile";
import { PROVIDER_BRANDS } from "../../components/provider-brands";
import { ProviderIcon, ProviderLogo } from "../../components/provider-icon";
import { cx } from "../../lib/cx";
import { compact } from "../../lib/format";
import {
  fanEntries, providersHeadline, type ProviderEntry,
} from "./overview-model";

function ProviderFan({ entries }: { entries: ProviderEntry[] }) {
  const shown = fanEntries(entries);
  const spots = shown.map((entry, index) => ({
    entry,
    x: index % 2 ? 640 : 560,
    y: shown.length > 1 ? 26 + (index * 184) / (shown.length - 1) : 118,
    solid: entry.state === "ok",
  }));
  return (
    <svg viewBox="330 0 350 236" preserveAspectRatio="xMaxYMid meet" className="h-full w-full" role="img" aria-label="Requests from RRouter to each provider">
      {spots.map(({ entry, x, y, solid }) => (
        <path
          key={entry.key}
          d={`M385,118C470,118 470,${y} ${x - 16},${y}`}
          fill="none"
          className="stroke-tile-ink"
          strokeWidth={Math.max(1.6, Math.min(9, Math.sqrt(entry.requests) / 13))}
          strokeDasharray={solid ? undefined : "2 7"}
          strokeLinecap="round"
          opacity={entry.state === "off" ? 0.45 : 0.85}
        />
      ))}
      {spots.map(({ entry, x, y, solid }) => (
        <foreignObject key={entry.key} x={x - 15} y={y - 15} width={30} height={30} data-tip={`${entry.label}\n${entry.requests.toLocaleString()} requests in 7 days`}>
          <span
            className={cx(
              "grid size-[30px] place-items-center rounded-lg",
              !solid
                ? "border-2 border-tile-ink bg-tile-plate text-tile-ink"
                : PROVIDER_BRANDS[entry.provider]
                  ? "bg-tile-ink text-white"
                  : "bg-tile-plate text-tile-ink",
            )}
          >
            <ProviderIcon provider={entry.group.legacyCustom ? "" : entry.provider} size={16} mono />
          </span>
        </foreignObject>
      ))}
      <circle cx={385} cy={118} r={33} className="fill-tile-ink" />
      <svg x={367} y={100} width={36} height={36} className="text-white">
        <BrandMark decorative />
      </svg>
    </svg>
  );
}

export function ProvidersHero({ entries, onAdd, onReview }: {
  entries: ProviderEntry[];
  onAdd: (() => void) | null;
  onReview: () => void;
}) {
  const { tone, title, detail } = providersHeadline(entries);
  return (
    <HeroTile tone={tone} title={title} detail={detail} art={<ProviderFan entries={entries} />}>
      {onAdd ? <button type="button" onClick={onAdd} className={HERO_PRIMARY}>Add a provider</button> : null}
      {tone === "mint" ? null : (
        <button type="button" onClick={onReview} className={HERO_SECONDARY}>Review</button>
      )}
    </HeroTile>
  );
}

export function ProviderStats({ entries, limitsKnown }: { entries: ProviderEntry[]; limitsKnown: boolean }) {
  const count = (state: ProviderEntry["state"]) => entries.filter((entry) => entry.state === state).length;
  const accounts = entries.reduce((sum, entry) => sum + entry.accounts, 0);
  const limited = entries.reduce((sum, entry) => sum + entry.limited, 0);
  return (
    <>
      <StatTile value={entries.length} label={entries.length === 1 ? "provider" : "providers"}>
        <SplitBar
          parts={[
            { label: "Ready", value: count("ok"), color: "var(--color-pos-fill)" },
            { label: "Running low", value: count("low"), color: "var(--tile-amber)" },
            { label: "Not serving", value: count("out"), color: "var(--tile-coral)" },
            { label: "Off", value: count("off"), color: "var(--color-series-6)" },
          ]}
        />
      </StatTile>
      <StatTile value={accounts} label={accounts === 1 ? "account" : "accounts"}>
        {limitsKnown ? (
          <SplitBar
            parts={[
              { label: "With limits", value: limited, color: "var(--color-series-1)" },
              { label: "No limits", value: accounts - limited, color: "var(--color-series-6)" },
            ]}
          />
        ) : null}
      </StatTile>
    </>
  );
}

export function BusiestProviders({ entries, dayLabels, onOpen }: {
  entries: ProviderEntry[];
  dayLabels: string[];
  onOpen: (key: string) => void;
}) {
  const busiest = entries
    .filter((entry) => entry.requests > 0)
    .sort((a, b) => b.requests - a.requests)
    .slice(0, 3);
  if (busiest.length < 3) return null;
  return busiest.map((entry, index) => (
    <Tile key={entry.key} span="col-span-12 md:col-span-4" className="min-h-[232px]">
      <div className="flex min-w-0 items-center gap-3">
        <ProviderLogo provider={entry.provider} />
        <div className="min-w-0">
          <h2 className="truncate text-body font-semibold">
            <button type="button" onClick={() => onOpen(entry.key)} className="after:absolute after:inset-0 after:z-10 after:h-[120px]">
              {entry.label}
            </button>
          </h2>
          <p className="text-small text-muted">{entry.accounts} account{entry.accounts === 1 ? "" : "s"}</p>
        </div>
      </div>
      <p className="mt-3.5 text-kpi font-bold max-sm:text-[34px]">{compact(entry.requests)}</p>
      <p className="text-small text-muted">requests in 7 days</p>
      <BleedArea
        color={`var(--color-series-${index + 1})`}
        label={`${entry.label} requests per day`}
        points={entry.daily.map((value, day) => ({ value, tip: `${dayLabels[day]}\n${value.toLocaleString()} requests` }))}
      />
    </Tile>
  ));
}
