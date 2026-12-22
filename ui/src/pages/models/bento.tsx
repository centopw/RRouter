import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import {
  ArrowRight,
  ArrowSquareOut,
  Check,
  Copy,
  FunnelSimple,
  Gauge,
  Lightning,
  Play,
  Scales,
  SquaresFour,
  Table,
  Tag,
  X,
} from "@phosphor-icons/react";
import { Link } from "react-router-dom";
import type { Model, ModelProvider, ProbeRun } from "../../lib/api";
import { compact, ms } from "../../lib/format";
import { cx } from "../../lib/cx";
import { dollars, isFree } from "./price";
import type { UnifiedRow } from "./unified-rows";

export type RoutePolicy = "cost" | "fast" | "balanced";

export type BentoView = "cards" | "table";

export type QuickFilter = "all" | "free" | "reasoning" | "context";

const POLICY_COPY: Array<{
  id: RoutePolicy;
  title: string;
  hint: string;
  Icon: typeof Tag;
}> = [
  { id: "cost", title: "Lowest Cost", hint: "Prefer free / cheapest /1M", Icon: Tag },
  { id: "fast", title: "Fastest", hint: "Lowest measured latency", Icon: Lightning },
  { id: "balanced", title: "Balanced", hint: "Cost + uptime score", Icon: Scales },
];

export function RoutingPolicyCard({
  policy,
  onPolicy,
  routes,
  free,
  hidden,
  defaultPreset,
}: {
  policy: RoutePolicy;
  onPolicy: (next: RoutePolicy) => void;
  routes: number;
  free: number;
  hidden: number;
  defaultPreset: string | null;
}) {
  return (
    <section className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-4 sm:p-5 lg:col-span-5">
      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-body font-bold text-bgw-ink">Default Routing Policy</h2>
          <p className="mt-0.5 text-caption text-bgw-muted">
            Applies when multiple providers serve the same model.
          </p>
        </div>
        <span className="shrink-0 rounded-full bg-bgw-sage-soft px-2 py-0.5 text-caption font-medium text-bgw-sage">
          Auto-failover on
        </span>
      </div>

      <div className="grid flex-1 grid-cols-3 gap-2">
        {POLICY_COPY.map((option) => {
          const active = option.id === policy;
          const Icon = option.Icon;
          return (
            <button
              key={option.id}
              type="button"
              aria-pressed={active}
              onClick={() => onPolicy(option.id)}
              className={cx(
                "flex min-w-0 flex-col justify-between gap-2 rounded-xl p-3 text-left transition-colors",
                active
                  ? "border-2 border-bgw-primary bg-bgw-primary-soft/60"
                  : "border border-bgw-border bg-bgw-elevated hover:border-bgw-strong",
              )}
            >
              <span className="flex items-center justify-between">
                <Icon
                  size={16}
                  weight={active ? "fill" : "regular"}
                  aria-hidden
                  className={active ? "text-bgw-primary" : "text-bgw-muted"}
                />
                {active ? (
                  <Check
                    size={14}
                    weight="bold"
                    aria-hidden
                    className="text-bgw-primary"
                  />
                ) : null}
              </span>
              <span className="block min-w-0">
                <span
                  className={cx(
                    "block truncate text-caption font-bold",
                    active ? "text-bgw-primary" : "text-bgw-ink",
                  )}
                >
                  {option.title}
                </span>
                <span className="mt-0.5 block text-caption leading-snug text-bgw-muted">
                  {option.hint}
                </span>
              </span>
            </button>
          );
        })}
      </div>

      <div className="flex items-center justify-between gap-3 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2 font-mono text-caption tabular-nums text-bgw-muted">
        <span className="shrink-0 font-semibold text-bgw-ink">
          {routes.toLocaleString()} routed
        </span>
        <span className="truncate">
          {free.toLocaleString()} free · {hidden.toLocaleString()} hidden
        </span>
        <span className="min-w-0 truncate text-right" title={defaultPreset ?? "none"}>
          preset {defaultPreset ?? "—"}
        </span>
      </div>
    </section>
  );
}

function providerBadge(provider: ModelProvider): { label: string; tone: string } {
  if (provider.kind === "oauth") {
    return { label: "SUB", tone: "bg-bgw-primary-soft text-bgw-primary" };
  }
  if (provider.kind === "local") {
    return { label: "FREE", tone: "bg-bgw-sage-soft text-bgw-sage" };
  }
  return { label: "PER 1M", tone: "bg-bgw-subtle text-bgw-muted" };
}

function cheapestInput(models: Model[]): number | null {
  let best: number | null = null;
  for (const model of models) {
    if (!model.cost) continue;
    if (isFree(model.cost)) return 0;
    if (best === null || model.cost.input < best) best = model.cost.input;
  }
  return best;
}

export function ActiveProvidersCard({
  providers,
  models,
}: {
  providers: ModelProvider[];
  models: Model[];
}) {
  const stats = useMemo(() => {
    const byProvider = new Map<string, Model[]>();
    for (const model of models) {
      const list = byProvider.get(model.provider);
      if (list) list.push(model);
      else byProvider.set(model.provider, [model]);
    }
    return byProvider;
  }, [models]);

  const healthy = providers.filter((provider) => provider.has_connection).length;
  const ranked = useMemo(() => {
    const rank = (provider: ModelProvider) => {
      const count = stats.get(provider.id)?.length ?? 0;
      if (provider.has_connection && count > 0) return 0;
      if (count > 0) return 1;
      return 2;
    };
    return [...providers].sort(
      (a, b) => rank(a) - rank(b) || a.display.localeCompare(b.display),
    );
  }, [providers, stats]);
  const shown = ranked.slice(0, 4);
  const rest = ranked.length - shown.length;

  return (
    <section className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-4 sm:p-5 lg:col-span-7">
      <div className="flex items-center justify-between gap-2">
        <h2 className="text-body font-bold text-bgw-ink">
          Active Providers ({healthy}/{providers.length} Healthy)
        </h2>
        <Link
          to="/providers"
          className="text-caption font-semibold text-bgw-primary hover:underline"
        >
          Manage all →
        </Link>
      </div>

      <div className="grid flex-1 grid-cols-1 gap-2.5 sm:grid-cols-2">
        {shown.map((provider) => {
          const badge = providerBadge(provider);
          const providerModels = stats.get(provider.id) ?? [];
          const free = providerModels.filter((model) => isFree(model.cost)).length;
          const cheapest = cheapestInput(providerModels);
          return (
            <div
              key={provider.id}
              className="flex items-center justify-between gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-3"
            >
              <div className="min-w-0">
                <div className="flex items-center gap-1.5">
                  <span
                    aria-hidden
                    className={cx(
                      "h-2 w-2 shrink-0 rounded-full",
                      provider.has_connection ? "bg-bgw-sage" : "bg-bgw-amber",
                    )}
                  />
                  <span className="truncate text-caption font-bold text-bgw-ink">
                    {provider.display}
                  </span>
                  <span
                    className={cx(
                      "shrink-0 rounded px-1.5 py-0.5 font-mono text-caption",
                      badge.tone,
                    )}
                  >
                    {badge.label}
                  </span>
                </div>
                <div className="mt-1 font-mono text-caption tabular-nums text-bgw-muted">
                  {providerModels.length.toLocaleString()} models · {free} free
                </div>
              </div>
              <span
                className={cx(
                  "shrink-0 font-mono text-caption font-semibold tabular-nums",
                  cheapest === 0 ? "text-bgw-sage" : "text-bgw-ink",
                )}
              >
                {cheapest === null
                  ? "—"
                  : cheapest === 0
                    ? "$0.00"
                    : `${dollars(cheapest).replace(/0+$/, "").replace(/\.$/, "")}+`}
              </span>
            </div>
          );
        })}
      </div>
      {rest > 0 ? (
        <Link
          to="/providers"
          className="font-mono text-caption tabular-nums text-bgw-muted hover:text-bgw-ink"
        >
          +{rest.toLocaleString()} unconfigured · Manage all →
        </Link>
      ) : null}
    </section>
  );
}

const QUICK_FILTERS: Array<{ id: QuickFilter; label: string }> = [
  { id: "all", label: "All" },
  { id: "free", label: "Free ($0/1M)" },
  { id: "reasoning", label: "Reasoning" },
  { id: "context", label: "200K+ Context" },
];

export function DirectoryHeader({
  total,
  quick,
  onQuick,
  view,
  onView,
  advanced,
  onAdvancedActive,
}: {
  total: number;
  quick: QuickFilter;
  onQuick: (next: QuickFilter) => void;
  view: BentoView;
  onView: (next: BentoView) => void;
  advanced: number;
  onAdvancedActive: boolean;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 px-5 pt-5">
      <div className="flex items-center gap-2.5">
        <h2 className="text-body font-bold text-bgw-ink">Model Directory</h2>
        <span className="rounded-full bg-bgw-subtle px-2 py-0.5 font-mono text-caption tabular-nums text-bgw-muted">
          {total.toLocaleString()} available
        </span>
      </div>
      <div className="flex flex-wrap items-center gap-1.5">
        {QUICK_FILTERS.map((option) => {
          const active = option.id === quick;
          return (
            <button
              key={option.id}
              type="button"
              aria-pressed={active}
              onClick={() => onQuick(option.id)}
              className={cx(
                "rounded-full px-3 py-1 text-caption font-medium transition-colors",
                active
                  ? "bg-bgw-ink text-bgw-on-primary"
                  : "bg-bgw-elevated text-bgw-muted hover:text-bgw-ink",
              )}
            >
              {option.label}
            </button>
          );
        })}
        <span className="mx-1 h-4 w-px bg-surface-3" aria-hidden />
        <span
          className={cx(
            "inline-flex items-center gap-1 rounded-full px-2 py-1 font-mono text-caption tabular-nums",
            onAdvancedActive
              ? "bg-bgw-primary-soft text-bgw-primary"
              : "text-bgw-muted",
          )}
        >
          <FunnelSimple size={12} aria-hidden />
          {advanced}
        </span>
        <div
          role="group"
          aria-label="View"
          className="ml-1 flex items-center gap-0.5 rounded-lg border border-bgw-border bg-bgw-elevated p-0.5"
        >
          <button
            type="button"
            aria-pressed={view === "cards"}
            title="Card view"
            onClick={() => onView("cards")}
            className={cx(
              "flex h-6 w-7 items-center justify-center rounded-md transition-colors",
              view === "cards"
                ? "bg-bgw-surface text-bgw-ink"
                : "text-bgw-muted hover:text-bgw-ink",
            )}
          >
            <SquaresFour size={13} aria-hidden />
          </button>
          <button
            type="button"
            aria-pressed={view === "table"}
            title="Table view"
            onClick={() => onView("table")}
            className={cx(
              "flex h-6 w-7 items-center justify-center rounded-md transition-colors",
              view === "table"
                ? "bg-bgw-surface text-bgw-ink"
                : "text-bgw-muted hover:text-bgw-ink",
            )}
          >
            <Table size={13} aria-hidden />
          </button>
        </div>
      </div>
    </div>
  );
}

export function quickMatches(row: UnifiedRow, quick: QuickFilter): boolean {
  if (quick === "all") return true;
  if (row.kind !== "model" || !row.model) return false;
  const model = row.model;
  if (quick === "free") return isFree(model.cost);
  if (quick === "reasoning") {
    return Boolean(model.capabilities.reasoning || model.reasoning);
  }
  return (model.context ?? 0) >= 200_000;
}

function pricePair(model: Model): ReactNode {
  if (!model.cost) return <span className="text-bgw-muted">price —</span>;
  if (isFree(model.cost)) {
    return (
      <span className="font-semibold text-bgw-sage">
        $0 / $0 <span className="text-caption">free</span>
      </span>
    );
  }
  return (
    <span className="font-semibold text-bgw-ink">
      {dollars(model.cost.input).replace(/0+(?=$|\.)/, "")} /{" "}
      {dollars(model.cost.output).replace(/0+(?=$|\.)/, "")}{" "}
      <span className="text-caption text-bgw-muted">/1M</span>
    </span>
  );
}

function probeLatency(probe: ProbeRun | null | undefined): number | null {
  if (!probe || probe.status !== "done") return null;
  const pass = probe.results.find((result) => result.status === "pass");
  return pass ? pass.latency_ms : null;
}

function ModelBentoCard({
  row,
  providerLabel,
  latency,
  onOpen,
  onProbe,
}: {
  row: UnifiedRow;
  providerLabel: string;
  latency: number | null;
  onOpen: () => void;
  onProbe?: () => void;
}) {
  if (row.kind !== "model" || !row.model) {
    const name = row.kind === "model" ? row.ref : row.name;
    return (
      <div className="flex flex-col justify-between gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-4">
        <div className="min-w-0">
          <div className="truncate text-body font-bold text-bgw-ink">{name}</div>
          <div className="truncate font-mono text-caption text-bgw-muted">{row.ref}</div>
        </div>
        <div className="flex items-center justify-between border-t border-bgw-border pt-2 text-caption">
          <span className="rounded bg-bgw-subtle px-2 py-0.5 font-mono text-caption font-semibold text-bgw-ink">
            {row.kind === "combo" ? "COMBO" : "ALIAS"}
          </span>
          <Link
            to={`/playground/chat?model=${encodeURIComponent(name)}`}
            className="inline-flex items-center gap-1 font-mono text-caption text-bgw-primary hover:underline"
          >
            <Play size={11} aria-hidden />
            Test
          </Link>
        </div>
      </div>
    );
  }

  const model = row.model;
  return (
    <div className="group relative flex flex-col justify-between gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-4 transition-colors hover:border-bgw-primary">
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <button
            type="button"
            onClick={onOpen}
            className="block max-w-full truncate text-left text-body font-bold text-bgw-ink after:absolute after:inset-0 after:content-['']"
          >
            {model.display ?? model.id}
          </button>
          <div className="truncate font-mono text-caption text-bgw-muted">{model.id}</div>
        </div>
        <span className="shrink-0 rounded bg-bgw-primary-soft px-2 py-0.5 font-mono text-caption font-semibold text-bgw-primary">
          {providerLabel}
        </span>
      </div>
      <div className="flex items-center justify-between gap-2 border-t border-bgw-border pt-2 font-mono text-caption tabular-nums">
        <span className="truncate text-bgw-muted">
          {model.context ? `${compact(model.context)} ctx` : "ctx —"}
          {latency !== null ? ` · ${ms(latency)}` : ""}
        </span>
        <span className="shrink-0">{pricePair(model)}</span>
      </div>
      {onProbe ? (
        <button
          type="button"
          onClick={onProbe}
          className="absolute right-2 top-2 z-[1] hidden rounded-md border border-bgw-border bg-bgw-surface p-1 text-bgw-muted hover:text-bgw-ink group-hover:block"
          title="Probe capacity & capabilities"
        >
          <Gauge size={12} aria-hidden />
        </button>
      ) : null}
    </div>
  );
}

export function BentoModelGrid({
  rows,
  probes,
  labelOf,
  onOpen,
  onProbe,
}: {
  rows: UnifiedRow[];
  probes: ReadonlyMap<string, ProbeRun>;
  labelOf: (provider: string) => string;
  onOpen: (ref: string) => void;
  onProbe?: (model: Model) => void;
}) {
  return (
    <div className="grid grid-cols-1 gap-3.5 p-5 pt-4 md:grid-cols-2 xl:grid-cols-3">
      {rows.map((row) => (
        <ModelBentoCard
          key={row.ref}
          row={row}
          providerLabel={
            row.kind === "model" && row.model ? labelOf(row.model.provider) : "rrouter"
          }
          latency={row.kind === "model" ? probeLatency(probes.get(row.ref)) : null}
          onOpen={() => onOpen(row.ref)}
          onProbe={
            row.kind === "model" && row.model && onProbe
              ? () => onProbe(row.model as Model)
              : undefined
          }
        />
      ))}
    </div>
  );
}

function CopyButton({ text, label }: { text: string; label: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);

  const copy = useCallback(() => {
    void navigator.clipboard?.writeText(text).then(
      () => setCopied(true),
      () => undefined,
    );
  }, [text]);

  return (
    <button
      type="button"
      onClick={copy}
      className="inline-flex items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-elevated px-3 py-1.5 text-caption font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle"
    >
      {copied ? <Check size={15} aria-hidden /> : <Copy size={15} aria-hidden />}
      <span>{copied ? "Copied" : label}</span>
    </button>
  );
}

function capabilityChips(model: Model): Array<{ label: string; strong: boolean }> {
  const caps = model.capabilities;
  const chips: Array<{ label: string; strong: boolean }> = [];
  if (caps.tools) chips.push({ label: "Tool calling", strong: true });
  if (caps.vision) chips.push({ label: "Vision", strong: true });
  if (caps.reasoning) chips.push({ label: "Reasoning", strong: true });
  if (caps.pdf) chips.push({ label: "PDF input", strong: false });
  if (caps.audio_input) chips.push({ label: "Audio input", strong: false });
  if (caps.audio_output) chips.push({ label: "Audio output", strong: false });
  if (caps.image_output) chips.push({ label: "Image output", strong: false });
  if (caps.search) chips.push({ label: "Web search", strong: false });
  if (chips.length === 0) chips.push({ label: "Text only", strong: false });
  return chips;
}

export function ModelDetailDrawer({
  model,
  routes,
  probes,
  labelOf,
  onClose,
}: {
  model: Model;
  routes: Model[];
  probes: ReadonlyMap<string, ProbeRun>;
  labelOf: (provider: string) => string;
  onClose: () => void;
}) {
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const origin = useMemo(
    () => (typeof window === "undefined" ? "" : window.location.origin),
    [],
  );
  const snippet = useMemo(
    () =>
      `curl ${origin}/v1/chat/completions \\\n  -H "Authorization: Bearer $RROUTER_API_KEY" \\\n  -H "Content-Type: application/json" \\\n  -d '{"model":"${model.ref}","messages":[{"role":"user","content":"Hello"}]}'`,
    [origin, model.ref],
  );
  const latency = probeLatency(probes.get(model.ref));
  const healthy = routes.filter((route) => route.available && route.enabled).length;

  return (
    <div className="fixed inset-0 z-[var(--z-modal)] flex justify-end">
      <button
        type="button"
        aria-label="Close model detail"
        onClick={onClose}
        className="absolute inset-0 bg-black/30"
      />
      <aside
        role="dialog"
        aria-modal="true"
        aria-label={`${model.display ?? model.id} detail`}
        className="relative flex h-full w-full max-w-2xl flex-col gap-4 overflow-y-auto border-l border-bgw-border bg-bgw-bg p-6"
      >
        <div className="flex flex-col gap-3">
          <button
            type="button"
            onClick={onClose}
            className="inline-flex w-fit items-center gap-1.5 text-caption font-medium text-bgw-muted hover:text-bgw-ink"
          >
            <ArrowRight size={16} className="rotate-180" aria-hidden />
            <span>Back to Models</span>
          </button>
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex min-w-0 flex-wrap items-center gap-2.5">
              <h2 className="text-2xl font-bold tracking-tight text-bgw-ink">
                {model.display ?? model.id}
              </h2>
              <span className="rounded-full bg-bgw-sage-soft px-2 py-0.5 text-caption font-semibold text-bgw-sage">
                {healthy > 0 ? `Healthy · ${healthy} route${healthy === 1 ? "" : "s"}` : "No healthy route"}
              </span>
              <button
                type="button"
                className="ml-auto flex h-7 w-7 items-center justify-center rounded-lg text-bgw-muted hover:bg-bgw-subtle hover:text-bgw-ink"
                onClick={onClose}
                aria-label="Close"
              >
                <X size={16} aria-hidden />
              </button>
            </div>
            <div className="flex w-full flex-wrap items-center gap-2">
              <CopyButton text={model.ref} label={model.ref} />
              <Link
                to={`/playground/chat?model=${encodeURIComponent(model.ref)}`}
                className="inline-flex items-center gap-1.5 rounded-lg bg-bgw-primary px-3.5 py-2 text-caption font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover"
              >
                <Play size={14} aria-hidden />
                Test in Playground
              </Link>
            </div>
          </div>
        </div>

        <div className="grid grid-cols-2 gap-3">
          {[
            {
              label: "Context Window",
              value: model.context ? compact(model.context) : "—",
              hint: model.max_output ? `${compact(model.max_output)} max output` : "max output —",
              tone: "text-bgw-muted",
            },
            {
              label: "Input / Output",
              value: model.cost
                ? isFree(model.cost)
                  ? "$0 / $0"
                  : `${dollars(model.cost.input)} / ${dollars(model.cost.output)}`
                : "—",
              hint: "per 1M tokens",
              tone: "text-bgw-muted",
            },
            {
              label: "Measured Latency",
              value: latency === null ? "—" : ms(latency),
              hint: latency === null ? "never probed" : "latest probe",
              tone: "text-bgw-sage",
            },
            {
              label: "Upstream Routes",
              value: String(routes.length),
              hint: `${healthy} serving now`,
              tone: "text-bgw-muted",
            },
          ].map((tile) => (
            <div
              key={tile.label}
              className="flex flex-col justify-between gap-1.5 rounded-2xl border border-bgw-border bg-bgw-surface p-4"
            >
              <span className="text-caption text-bgw-muted">{tile.label}</span>
              <span className="font-mono text-xl font-bold tabular-nums text-bgw-ink">
                {tile.value}
              </span>
              <span className={cx("font-mono text-caption tabular-nums", tile.tone)}>
                {tile.hint}
              </span>
            </div>
          ))}
        </div>

        <div className="grid grid-cols-1 gap-4">
          <section className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div className="flex items-center justify-between gap-2">
              <div>
                <h3 className="text-body font-bold text-bgw-ink">Upstream Provider Routes</h3>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  Failover order follows the active routing policy.
                </p>
              </div>
              <span className="rounded bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-ink">
                Auto-failover on
              </span>
            </div>
            <div className="flex flex-col gap-2.5">
              {routes.map((route, index) => {
                const routeLatency = probeLatency(probes.get(route.ref));
                return (
                  <div
                    key={route.ref}
                    className={cx(
                      "flex flex-wrap items-center justify-between gap-3 rounded-xl bg-bgw-elevated p-3.5",
                      index === 0
                        ? "border-2 border-bgw-primary"
                        : "border border-bgw-border",
                    )}
                  >
                    <div className="flex min-w-0 items-center gap-3">
                      <span
                        className={cx(
                          "flex h-6 w-6 shrink-0 items-center justify-center rounded-md font-mono text-caption font-bold",
                          index === 0
                            ? "bg-bgw-primary text-bgw-on-primary"
                            : "bg-bgw-subtle text-bgw-ink",
                        )}
                      >
                        {index + 1}
                      </span>
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="truncate text-caption font-bold text-bgw-ink">
                            {labelOf(route.provider)}
                          </span>
                          <span
                            className={cx(
                              "shrink-0 rounded px-1.5 py-0.5 font-mono text-caption font-semibold",
                              route.available && route.enabled
                                ? "bg-bgw-sage-soft text-bgw-sage"
                                : "bg-bgw-amber-soft text-bgw-amber",
                            )}
                          >
                            {route.available && route.enabled ? "READY" : "UNAVAILABLE"}
                          </span>
                        </div>
                        <div className="mt-0.5 font-mono text-caption tabular-nums text-bgw-muted">
                          {routeLatency === null ? "latency —" : `${ms(routeLatency)} avg`} ·{" "}
                          {route.context ? `${compact(route.context)} ctx` : "ctx —"}
                        </div>
                      </div>
                    </div>
                    <div className="shrink-0 text-right font-mono tabular-nums">
                      <div className="text-caption font-bold text-bgw-ink">
                        {route.cost
                          ? isFree(route.cost)
                            ? "$0.00"
                            : `${dollars(route.cost.input)} / ${dollars(route.cost.output)}`
                          : "—"}
                      </div>
                      <div className="text-caption text-bgw-muted">
                        {index === 0 ? "Primary route" : `Fallback #${index}`}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          </section>

          <section className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div>
              <h3 className="text-body font-bold text-bgw-ink">Capabilities &amp; Parameters</h3>
              <p className="mt-0.5 text-caption text-bgw-muted">
                Supported modalities and gateway defaults.
              </p>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {capabilityChips(model).map((chip) => (
                <span
                  key={chip.label}
                  className={cx(
                    "rounded-lg px-2.5 py-1 text-caption font-medium",
                    chip.strong
                      ? "bg-bgw-sage-soft text-bgw-sage"
                      : "bg-bgw-subtle text-bgw-ink",
                  )}
                >
                  {chip.label}
                </span>
              ))}
            </div>
            <div className="grid grid-cols-2 gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-3 font-mono text-caption tabular-nums">
              <div>
                <div className="text-caption text-bgw-muted">ORG / PROVIDER</div>
                <div className="mt-0.5 truncate font-semibold text-bgw-ink">
                  {labelOf(model.provider)}
                </div>
              </div>
              <div>
                <div className="text-caption text-bgw-muted">SOURCE</div>
                <div className="mt-0.5 font-semibold text-bgw-sage">{model.source}</div>
              </div>
            </div>
          </section>
        </div>

        <section className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-body font-bold text-bgw-ink">Quick Request Snippet</h3>
              <p className="mt-0.5 text-caption text-bgw-muted">
                Send OpenAI-compatible requests through this gateway.
              </p>
            </div>
            <CopyButton text={snippet} label="Copy cURL" />
          </div>
          <pre className="overflow-x-auto rounded-xl border border-bgw-border bg-bgw-elevated p-4 font-mono text-caption leading-relaxed text-bgw-ink">
            {snippet}
          </pre>
          <Link
            to={`/playground/chat?model=${encodeURIComponent(model.ref)}`}
            className="inline-flex w-fit items-center gap-1.5 text-caption font-semibold text-bgw-primary hover:underline"
          >
            <Lightning size={13} aria-hidden />
            Open this model in Playground
            <ArrowSquareOut size={12} aria-hidden />
          </Link>
        </section>
      </aside>
    </div>
  );
}
