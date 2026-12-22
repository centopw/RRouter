import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api, type CompressionStats } from "../lib/api";
import { compact, pct } from "../lib/format";
import { useCompressionStats } from "../lib/queries";
import {
  AlertBanner,
  Card,
  CardHeader,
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
  { id: "gentle", label: "Gentle", hint: "tool results over 16 KB keep the best 8 KB" },
  { id: "balanced", label: "Balanced", hint: "over 8 KB keep the best 4 KB" },
  { id: "aggressive", label: "Aggressive", hint: "over 4 KB keep the best 1 KB" },
];

const LEVELS: ReadonlyArray<{ id: CompressionLevel; label: string; hint: string }> = [
  { id: "lite", label: "Lite", hint: "grammar intact, filler removed" },
  { id: "full", label: "Full", hint: "fragments, articles dropped" },
  { id: "ultra", label: "Ultra", hint: "telegraphic" },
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
      <PageHeader
        title="Compression"
        subtitle="The gateway trims what reaches and leaves the model. Each method runs per request, and its effect shows on that request's log."
      />

      {settings.isError ? (
        <div className="mb-4">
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

      <div
        className="mb-4 flex flex-wrap items-center gap-2 rounded-[var(--radius-card)] border border-line bg-surface-2 px-4 py-2.5 font-mono text-caption text-muted"
        aria-label="Request pipeline order"
      >
        <span>guardrails</span>
        <span aria-hidden className="text-faint">
          →
        </span>
        <span className={rtk ? "text-fg" : undefined}>RTK</span>
        <span aria-hidden className="text-faint">
          →
        </span>
        <span className={contextMode ? "text-fg" : undefined}>Context Mode</span>
        <span aria-hidden className="text-faint">
          →
        </span>
        <span className={caveman ? "text-fg" : undefined}>Caveman</span>
        <span aria-hidden className="text-faint">
          →
        </span>
        <span>provider</span>
      </div>

      <Card className="mb-4">
        <CardHeader
          title="Effect"
          action={
            <Segmented
              options={EFFECT_RANGES.map((option) => ({ id: option.id, label: option.label }))}
              value={range}
              onChange={(id) => setRange(id)}
              ariaLabel="effect time range"
            />
          }
        />
        <div className="px-5 pb-5">
          <dl className="grid min-h-[2.75rem] grid-cols-2 gap-x-6 gap-y-3 sm:grid-cols-3 lg:grid-cols-5">
            <div>
              <dt className="text-caption text-faint">Requests compressed</dt>
              <dd className="num mt-0.5 text-small text-fg">{effect.requests}</dd>
            </div>
            <div>
              <dt className="text-caption text-faint">RTK</dt>
              <dd className="num mt-0.5 flex flex-wrap items-baseline gap-x-1.5 text-small text-fg">
                <span>{effect.rtk.range}</span>
                {effect.rtk.percent ? (
                  <span className="text-caption text-muted">{effect.rtk.percent}</span>
                ) : null}
              </dd>
            </div>
            <div>
              <dt className="text-caption text-faint">Context Mode</dt>
              <dd className="num mt-0.5 flex flex-wrap items-baseline gap-x-1.5 text-small text-fg">
                <span>{effect.contextMode.range}</span>
                {effect.contextMode.percent ? (
                  <span className="text-caption text-muted">{effect.contextMode.percent}</span>
                ) : null}
              </dd>
            </div>
            <div>
              <dt className="text-caption text-faint">Est. tokens saved</dt>
              <dd className="num mt-0.5 text-small text-fg">{effect.tokensSaved}</dd>
            </div>
            <div>
              <dt className="text-caption text-faint">Caveman requests</dt>
              <dd className="num mt-0.5 text-small text-fg">{effect.cavemanRequests}</dd>
            </div>
          </dl>
          <p className="mt-3 text-caption text-faint">
            {stats.isError
              ? "The effect readout could not be loaded; the switches below are unaffected."
              : "Bytes and tokens here count RTK and Context Mode tool-result text only, never the whole prompt. Tokens are estimated at ~4 bytes per token, not a tokenizer run. Caveman adds a small instruction — its saving is on the reply, so it is counted here, not measured."}
          </p>
        </div>
      </Card>

      <Card>
        <CardHeader
          title="RTK"
          action={<span className="text-caption text-faint">input · tool results</span>}
        />
        <div className="flex flex-wrap items-start justify-between gap-4 px-5 pb-5">
          <div className="max-w-[62ch] space-y-3">
            <p className="text-small leading-relaxed text-muted">
              Compresses noisy tool results — git diffs, grep and find matches, build and test
              logs — before they reach the provider. Structure is kept and repetition dropped;
              error results are never touched.
            </p>
            <p className="text-small leading-relaxed text-muted">
              A client can bypass it for one request with{" "}
              <code className="rounded-md border border-line bg-surface-2 px-1.5 py-0.5 font-mono text-caption text-fg">
                x-rrouter-rtk: off
              </code>
              .
            </p>
          </div>
          <Toggle
            checked={rtk}
            label="RTK compression"
            disabled={busy}
            onChange={(next) => void save("rtk", { rtk: next })}
          />
        </div>
      </Card>

      <Card className="mt-4">
        <CardHeader
          title="Context Mode"
          action={<span className="text-caption text-faint">input · large tool results</span>}
        />
        <div className="flex flex-col gap-4 px-5 pb-5">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div className="max-w-[62ch] space-y-3">
              <p className="text-small leading-relaxed text-muted">
                Runs after RTK on tool results still over the level's threshold. Keeps the first
                and last lines plus the lines most related to what the tool was asked for — its
                command, file path or search pattern, and errors or warnings — up to the level's
                budget, and adds a one-line note telling the agent how to fetch the full text.
              </p>
              <p className="text-small leading-relaxed text-muted">
                The full text is kept in the gateway's memory for about an hour so the agent can
                fetch it with the same API key. It is never written to disk or a database, and a
                restart clears it. The same input always gives the same cut, so prompt caches stay
                valid.
              </p>
              <p className="text-small leading-relaxed text-muted">
                Never cuts error results, ranged reads (offset, limit, or view_range),
                cache-pinned blocks, or results under the threshold.
              </p>
              <p className="text-small leading-relaxed text-muted">
                A client can bypass it for one request with{" "}
                <code className="rounded-md border border-line bg-surface-2 px-1.5 py-0.5 font-mono text-caption text-fg">
                  x-rrouter-context-mode: off
                </code>
                .
              </p>
            </div>
            <Toggle
              checked={contextMode}
              label="Context Mode"
              disabled={busy}
              onChange={(next) => void save("context_mode", { context_mode: next })}
            />
          </div>

          <div className="grid gap-4 border-t border-line pt-4 md:grid-cols-[12rem_1fr] md:items-start">
            <div>
              <p className="text-small font-medium text-fg">Level</p>
              <p className="mt-0.5 text-caption text-faint">
                {contextMode ? "applies to the next request" : "turn Context Mode on to choose"}
              </p>
            </div>
            <div className="flex flex-col gap-3">
              <Select
                ariaLabel="Context Mode level"
                value={contextModeLevel}
                onChange={(next) =>
                  void save("context_mode_level", {
                    context_mode_level: next as ContextModeLevel,
                  })
                }
                disabled={!contextMode || busy}
                className="w-[12rem]"
              >
                {CONTEXT_MODE_LEVELS.map((option) => (
                  <option key={option.id} value={option.id}>
                    {option.label}
                  </option>
                ))}
              </Select>
              <dl className="grid gap-1 text-caption">
                {CONTEXT_MODE_LEVELS.map((option) => (
                  <div key={option.id} className="flex gap-2">
                    <dt
                      className={
                        option.id === contextModeLevel
                          ? "w-20 shrink-0 text-fg"
                          : "w-20 shrink-0 text-faint"
                      }
                    >
                      {option.label}
                    </dt>
                    <dd className={option.id === contextModeLevel ? "text-muted" : "text-faint"}>
                      {option.hint}
                    </dd>
                  </div>
                ))}
              </dl>
            </div>
          </div>

          <div className="grid gap-4 border-t border-line pt-4 md:grid-cols-[12rem_1fr] md:items-start">
            <div>
              <p className="text-small font-medium text-fg">What the model sees</p>
              <p className="mt-0.5 text-caption text-faint">sample trimmed tool result</p>
            </div>
            <pre className="min-w-0 overflow-x-auto whitespace-pre-wrap break-words rounded-[var(--radius-input)] border border-line bg-surface-2 px-3 py-2.5 font-mono text-caption leading-relaxed text-muted">
              <span className="text-fg">{"running 42 tests\n"}</span>
              <span className="text-faint">{"[... 212 lines omitted ...]\n"}</span>
              <span className="text-fg">{"test filters::tests::dedup_keeps_first ... FAILED\n"}</span>
              <span className="text-faint">
                {'[context-mode: kept 3912 of 48213 bytes, the parts most relevant to "Bash: cargo test -p rrouter-rtk". Full text for about an hour: GET /v1/context/3f9c1ad07e4b52c8a6d1f0b39e7c2458?q=<words> or ?offset=<line> on this API with the same key. Otherwise re-run the tool with a narrower filter or range.]'}
              </span>
            </pre>
          </div>
        </div>
      </Card>

      <Card className="mt-4">
        <CardHeader
          title="Caveman"
          action={<span className="text-caption text-faint">output · model replies</span>}
        />
        <div className="flex flex-col gap-4 px-5 pb-5">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <p className="max-w-[62ch] text-small leading-relaxed text-muted">
              Adds a terse-output style instruction to the system prompt, so replies come back
              shorter. It never edits code, paths, commands or error text — only the prose around
              them.
            </p>
            <Toggle
              checked={caveman}
              label="Caveman compression"
              disabled={busy}
              onChange={(next) => void save("caveman", { caveman: next })}
            />
          </div>

          <div className="grid gap-4 border-t border-line pt-4 md:grid-cols-[12rem_1fr] md:items-start">
            <div>
              <p className="text-small font-medium text-fg">Level</p>
              <p className="mt-0.5 text-caption text-faint">
                {caveman ? "applies to the next reply" : "turn Caveman on to choose"}
              </p>
            </div>
            <div className="flex flex-col gap-3">
              <Select
                ariaLabel="Caveman level"
                value={level}
                onChange={(next) => void save("level", { caveman_level: next as CompressionLevel })}
                disabled={!caveman || busy}
                className="w-[12rem]"
              >
                {LEVELS.map((option) => (
                  <option key={option.id} value={option.id}>
                    {option.label}
                  </option>
                ))}
              </Select>
              <dl className="grid gap-1 text-caption">
                {LEVELS.map((option) => (
                  <div key={option.id} className="flex gap-2">
                    <dt
                      className={
                        option.id === level ? "w-12 shrink-0 text-fg" : "w-12 shrink-0 text-faint"
                      }
                    >
                      {option.label}
                    </dt>
                    <dd className={option.id === level ? "text-muted" : "text-faint"}>
                      {option.hint}
                    </dd>
                  </div>
                ))}
              </dl>
            </div>
          </div>
        </div>
      </Card>
    </>
  );
}
