import { useState, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api, type CompressionStats } from "../lib/api";
import { SqueezeArt } from "../components/hero-art";
import { KpiTile } from "../components/molecules/KpiTile";
import { HeroTile, Tile, TileGrid } from "../components/molecules/Tile";
import { compact, pct } from "../lib/format";
import { useCompressionStats } from "../lib/queries";
import {
  AlertBanner,
  ErrorNote,
  PageHeader,
  Segmented,
  Select,
  Toggle,
} from "../components/ui";
import {
  GATEWAY_SETTINGS_KEY,
  useGatewaySettings,
  type Brand,
  type CompressionLevel,
  type CompressionSettings,
  type ContextModeLevel,
} from "./settings/gateway-settings";

const EFFECT_RANGES = [
  { id: "24", label: "24h", hours: 24 },
  { id: "168", label: "7d", hours: 168 },
  { id: "720", label: "30d", hours: 720 },
] as const;
type EffectRange = (typeof EFFECT_RANGES)[number]["id"];

const CONTEXT_MODE_LEVELS: ReadonlyArray<{
  id: ContextModeLevel;
  label: string;
  hint: string;
}> = [
  { id: "gentle", label: "Gentle", hint: "Tool results over 16 KB keep the best 8 KB" },
  { id: "balanced", label: "Balanced", hint: "Tool results over 8 KB keep the best 4 KB" },
  { id: "aggressive", label: "Aggressive", hint: "Tool results over 4 KB keep the best 1 KB" },
];

const LEVELS: ReadonlyArray<{ id: CompressionLevel; label: string; hint: string }> = [
  { id: "lite", label: "Lite", hint: "Full sentences without filler" },
  { id: "full", label: "Full", hint: "Short fragments, no articles" },
  { id: "ultra", label: "Ultra", hint: "As few words as possible" },
];

type SavingControl = "rtk" | "context_mode" | "context_mode_level" | "caveman" | "level";

export type ByteEffect = {
  range: string;
  percent: string | null;
};

export type CompressionEffectView = {
  requests: string;
  rtk: ByteEffect;
  contextMode: ByteEffect;
  tokensSaved: string;
  cavemanRequests: string;
};

function formatByteEffect(
  before: number | undefined,
  after: number | undefined,
  saved: number | undefined,
): ByteEffect {
  if (before === undefined && after === undefined) {
    return { range: "—", percent: null };
  }
  const b = before ?? 0;
  const a = after ?? 0;
  const s = Math.max(0, saved ?? b - a);
  return {
    range: `${compact(b)} → ${compact(a)}`,
    percent: b > 0 ? `−${pct((s * 100) / b)}` : null,
  };
}

export function formatCompressionEffect(sum?: CompressionStats): CompressionEffectView {
  if (!sum) {
    return {
      requests: "—",
      rtk: { range: "—", percent: null },
      contextMode: { range: "—", percent: null },
      tokensSaved: "—",
      cavemanRequests: "—",
    };
  }
  const tokensSaved =
    (sum.rtk_saved_tokens_estimate ?? 0) + (sum.context_saved_tokens_estimate ?? 0);
  return {
    requests: compact(sum.requests),
    rtk: formatByteEffect(sum.rtk_before, sum.rtk_after, sum.rtk_saved),
    contextMode: formatByteEffect(sum.context_before, sum.context_after, sum.context_saved),
    tokensSaved: compact(tokensSaved),
    cavemanRequests: compact(sum.caveman_requests),
  };
}

export default function Compression() {
  const settings = useGatewaySettings();
  const client = useQueryClient();
  const [saving, setSaving] = useState<null | SavingControl>(null);
  const [range, setRange] = useState<EffectRange>("168");
  const [error, setError] = useState<unknown>(null);

  const stored = settings.data?.compression;
  const rtk = stored?.rtk ?? true;
  const contextMode = stored?.context_mode ?? false;
  const contextModeLevel: ContextModeLevel = stored?.context_mode_level ?? "balanced";
  const caveman = stored?.caveman ?? false;
  const level: CompressionLevel = stored?.caveman_level ?? "full";
  const busy = saving !== null || settings.isPending;

  const effectWindow = EFFECT_RANGES.find((option) => option.id === range) ?? EFFECT_RANGES[1];
  const stats = useCompressionStats(effectWindow.hours);
  const effect = formatCompressionEffect(stats.data);

  const save = async (control: SavingControl, patch: CompressionSettings) => {
    setSaving(control);
    setError(null);
    try {
      const saved = await api.put<Brand>("/api/settings", { compression: patch });
      client.setQueryData<Brand>(GATEWAY_SETTINGS_KEY, (old) => ({
        ...(old ?? {}),
        ...(saved ?? {}),
        compression: { ...(old?.compression ?? {}), ...(saved?.compression ?? patch) },
      }));
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (e) {
      setError(e);
    } finally {
      setSaving(null);
    }
  };

  return (
    <>
      <PageHeader title="Compression" />

      {settings.isError ? (
        <div className="mb-2.5">
          <ErrorNote error={settings.error} onRetry={() => void settings.refetch()} />
        </div>
      ) : null}
      {error ? (
        <AlertBanner
          tone="neg"
          title="Could not save compression settings"
          onDismiss={() => setError(null)}
        >
          {error instanceof Error ? error.message : String(error)}
        </AlertBanner>
      ) : null}

      <TileGrid>
        <HeroTile
          tone="mint"
          title={stats.data ? `${effect.tokensSaved} tokens saved` : "Send fewer tokens"}
          detail="RRouter shortens long tool results before the model reads them."
          art={<SqueezeArt />}
        />
        <Tile title="Measured over" span="col-span-12 min-[1180px]:col-span-4">
          <Segmented
            options={EFFECT_RANGES.map((option) => ({ id: option.id, label: option.label }))}
            value={range}
            onChange={(id) => setRange(id)}
            ariaLabel="effect time range"
          />
          <p className="mt-4 text-small text-muted text-pretty">
            {stats.isError
              ? "The numbers could not be loaded. The switches below still work."
              : "Counts tool results only, not whole prompts, at about 4 bytes a token. Shorter replies from Caveman are not included."}
          </p>
        </Tile>
        <KpiTile className="col-span-6 md:col-span-3" value={effect.requests} label="Requests shortened" />
        <KpiTile className="col-span-6 md:col-span-3" value={effect.rtk.percent?.replace("−", "") ?? "—"} label="Cut by RTK" detail={effect.rtk.range} />
        <KpiTile className="col-span-6 md:col-span-3" value={effect.contextMode.percent?.replace("−", "") ?? "—"} label="Cut by Context Mode" detail={effect.contextMode.range} />
        <KpiTile className="col-span-6 md:col-span-3" value={effect.cavemanRequests} label="Caveman requests" />

        <Method
          title="RTK"
          summary="Removes repetition from tool results such as diffs, searches and test logs. Errors are never touched."
          header="x-rrouter-rtk: off"
          control={<Toggle checked={rtk} label="RTK compression" disabled={busy} onChange={(next) => void save("rtk", { rtk: next })} />}
        />

        <Method
          title="Context Mode"
          summary="Trims very large tool results to the parts that matter for the command, file or search."
          header="x-rrouter-context-mode: off"
          control={
            <Toggle
              checked={contextMode}
              label="Context Mode"
              disabled={busy}
              onChange={(next) => void save("context_mode", { context_mode: next })}
            />
          }
          level={
            <LevelPicker
              ariaLabel="Context Mode level"
              options={CONTEXT_MODE_LEVELS}
              value={contextModeLevel}
              disabled={!contextMode || busy}
              onChange={(next) => void save("context_mode_level", { context_mode_level: next })}
            />
          }
        />

        <Method
          title="Caveman"
          summary="Asks the model to reply more briefly. Code, paths, commands and error text stay complete."
          control={
            <Toggle checked={caveman} label="Caveman compression" disabled={busy} onChange={(next) => void save("caveman", { caveman: next })} />
          }
          level={
            <LevelPicker
              ariaLabel="Caveman level"
              options={LEVELS}
              value={level}
              disabled={!caveman || busy}
              onChange={(next) => void save("level", { caveman_level: next })}
            />
          }
        />

        <Tile title="What the model sees after Context Mode" span="col-span-12 min-[1180px]:col-span-8">
          <pre className="min-w-0 whitespace-pre-wrap break-words rounded-xl bg-surface-2 px-4 py-3.5 font-mono text-small text-muted">
            <span className="text-fg">{"running 42 tests\n"}</span>
            <span>{"[... 212 lines omitted ...]\n"}</span>
            <span className="text-fg">{"test filters::tests::dedup_keeps_first ... FAILED\n"}</span>
            <span>
              {'[context-mode: kept 3912 of 48213 bytes, the parts most relevant to "Bash: cargo test -p rrouter-rtk". Full text for about an hour: GET /v1/context/3f9c1ad07e4b52c8a6d1f0b39e7c2458?q=<words> or ?offset=<line> on this API with the same key. Otherwise re-run the tool with a narrower filter or range.]'}
            </span>
          </pre>
        </Tile>
        <Tile title="The full text" span="col-span-12 min-[1180px]:col-span-4">
          <p className="text-body text-pretty">
            The gateway keeps the full text in memory for about an hour, so the agent can fetch it with the same API key.
          </p>
          <p className="mt-3 text-small text-muted text-pretty">
            It is never written to disk or a database, and a restart clears it. Errors, partial file reads and pinned
            prompt parts are never cut, and the same input always gives the same cut, so prompt caches keep working.
          </p>
        </Tile>
      </TileGrid>
    </>
  );
}

function Method({ title, summary, header, control, level }: {
  title: string;
  summary: string;
  header?: string;
  control: ReactNode;
  level?: ReactNode;
}) {
  return (
    <Tile span="col-span-12 min-[768px]:col-span-6 min-[1180px]:col-span-4">
      <div className="flex items-center justify-between gap-4">
        <h2 className="text-heading font-semibold">{title}</h2>
        {control}
      </div>
      <p className="mb-4 mt-1 text-body text-muted text-pretty">{summary}</p>
      {level}
      {header ? (
        <p className="mt-auto pt-4 text-small text-muted">
          Skip it for one request with <code className="whitespace-nowrap font-mono text-fg">{header}</code>
        </p>
      ) : null}
    </Tile>
  );
}

function LevelPicker<T extends string>({ ariaLabel, options, value, disabled, onChange }: {
  ariaLabel: string;
  options: ReadonlyArray<{ id: T; label: string; hint: string }>;
  value: T;
  disabled: boolean;
  onChange: (next: T) => void;
}) {
  return (
    <>
      <Select ariaLabel={ariaLabel} value={value} onChange={(next) => onChange(next as T)} disabled={disabled} className="h-11">
        {options.map((option) => (
          <option key={option.id} value={option.id}>
            {option.label}
          </option>
        ))}
      </Select>
      <p className="mt-2 text-small text-muted">{options.find((option) => option.id === value)?.hint}</p>
    </>
  );
}
