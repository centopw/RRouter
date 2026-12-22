import { useEffect, useRef, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import {
  ArrowLeft,
  ArrowRight,
  ArrowsClockwise,
  Broadcast,
  CaretLeft,
  CaretRight,
  Check,
  Copy,
  Terminal,
  Trash,
} from "@phosphor-icons/react";
import { useMutation } from "@tanstack/react-query";
import { useCaptureText } from "./capture-viewer";
import { RequestPayloadPanel, ResponsePayloadPanel } from "./payload-inspector";
import { ModelSelect } from "./model-select";
import { ErrorNote, cx, statusText, useCopy } from "./ui";
import { ms, splitRef, usd, when } from "../lib/format";
import {
  canonicalEventRef,
  findModelRef,
  requestedRefOf,
  routedTargetOf,
  sameAsRef,
} from "../lib/model-ref";
import { useModels, useUsageDetail } from "../lib/queries";
import type { RequestAttempt, UsageEvent } from "../lib/api";
import { replayBodyText, replayRequest } from "../lib/api";

export type RequestInspectorDrawerProps = {
  row: UsageEvent | null;
  open?: boolean;
  onClose: () => void;
  baseUrl: string;
  keyNames?: Map<string, string>;
  providerName?: string;
  onPrev?: (() => void) | null;
  onNext?: (() => void) | null;
  positionLabel?: string;
  onDelete?: (() => void) | null;
};

export function RequestInspectorDrawer({
  row,
  open,
  onClose,
  baseUrl,
  keyNames,
  providerName,
  onPrev,
  onNext,
  positionLabel,
  onDelete,
}: RequestInspectorDrawerProps) {
  const isOpen = (open ?? true) && row !== null;
  if (!isOpen || !row) return null;

  return (
    <RequestInspectorBody
      row={row}
      onClose={onClose}
      baseUrl={baseUrl}
      keyNames={keyNames}
      providerName={providerName}
      onPrev={onPrev}
      onNext={onNext}
      positionLabel={positionLabel}
      onDelete={onDelete}
    />
  );
}

type TraceTab = "request" | "response" | "metadata" | "replay";

const TRACE_TABS: ReadonlyArray<{ id: TraceTab; label: string }> = [
  { id: "request", label: "Request Payload" },
  { id: "response", label: "Response Body" },
  { id: "metadata", label: "Metadata & Summary" },
  { id: "replay", label: "Replay Against Model" },
];

function RequestInspectorBody({
  row,
  onClose,
  baseUrl,
  keyNames,
  providerName,
  onPrev,
  onNext,
  positionLabel,
  onDelete,
}: Omit<RequestInspectorDrawerProps, "open" | "row"> & { row: UsageEvent }) {
  const [opener] = useState<HTMLElement | null>(() =>
    typeof document !== "undefined" && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null,
  );
  const [tab, setTab] = useState<TraceTab>("request");

  useEffect(
    () => () => {
      requestAnimationFrame(() => {
        if (!opener?.isConnected) return;
        if (document.activeElement === null || document.activeElement === document.body) {
          opener.focus({ preventScroll: true });
        }
      });
    },
    [opener],
  );

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
        return;
      }
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable ||
          Boolean(target.closest("[role='listbox']")))
      ) {
        return;
      }
      if (event.key === "ArrowLeft" && onPrev) {
        event.preventDefault();
        onPrev();
      } else if (event.key === "ArrowRight" && onNext) {
        event.preventDefault();
        onNext();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose, onPrev, onNext]);

  const failed = row.status >= 400 || row.error !== null;
  const endpoint = row.endpoint ?? "/v1/chat/completions";
  const measured = !failed && row.ttft_ms > 0 && row.ttft_ms < row.latency_ms;
  const generation = row.latency_ms - row.ttft_ms;
  const phased = measured && row.upstream_ms > 0 && row.upstream_ms <= row.ttft_ms;
  const waitMs = phased ? row.ttft_ms - row.upstream_ms : 0;

  const detail = useUsageDetail(row.request_id || null);
  const registry = useModels();
  const { refetch } = detail;
  const seen = useRef({ id: row.request_id, status: row.status });
  useEffect(() => {
    const prev = seen.current;
    seen.current = { id: row.request_id, status: row.status };
    if (prev.id === row.request_id && prev.status !== row.status) void refetch();
  }, [row.request_id, row.status, refetch]);

  const attempts = detail.data?.attempts ?? [];
  const keyName = (row.key_id ? keyNames?.get(row.key_id) : undefined) ?? "—";
  const requestedRef = requestedRefOf(row);
  const routedTo = routedTargetOf(row, registry.data);
  const resolvedRef = row.resolved_ref?.trim() || "";
  const route = (row.route ?? row.route_trail?.split("\n") ?? [])
    .map((step) => step.trim())
    .filter(Boolean);
  const sameAs = sameAsRef(row, registry.data);
  const contextWindow =
    findModelRef(registry.data, routedTo || requestedRef || row.model)?.context ?? null;
  const modelRef = canonicalEventRef(row, registry.data) || requestedRef;
  const inspectConnectionId =
    row.connection_id ?? attempts.find((attempt) => attempt.connection_id)?.connection_id ?? null;
  const replayTo = modelRef ? `/playground/chat?model=${encodeURIComponent(modelRef)}` : null;
  const capturePart = tab === "response" ? "response" : "request";
  const captureText = useCaptureText(row.request_id || null, capturePart);

  const summary = {
    request_id: row.request_id || null,
    ts: row.ts,
    status: row.status,
    streamed: row.streamed,
    method: row.method,
    endpoint,
    protocol: row.protocol,
    provider: providerName ?? row.provider,
    requested_model: requestedRef,
    routed_model: routedTo || null,
    resolved_ref: resolvedRef || null,
    connection_id: row.connection_id,
    session_id: row.session_id,
    latency_ms: row.latency_ms,
    ttft_ms: row.ttft_ms,
    upstream_ms: row.upstream_ms,
    input_tokens: row.input_tokens,
    output_tokens: row.output_tokens,
    cache_read_tokens: row.cache_read_tokens,
    cache_write_tokens: row.cache_write_tokens,
    reasoning_tokens: row.reasoning_tokens,
    reasoning_effort: row.reasoning_effort,
    finish_reason: row.finish_reason,
    cost_micros: row.cost_micros,
    attempts: attempts.map((attempt) => ({
      attempt: attempt.attempt,
      provider: attempt.provider,
      model: attempt.model,
      status: attempt.status,
      latency_ms: attempt.latency_ms,
      error: attempt.error,
    })),
  };
  const copyJson =
    tab === "request" || tab === "response"
      ? captureText
      : JSON.stringify(summary, null, 2);

  return (
    <div
      role="dialog"
      aria-label={`Request ${row.request_id ? row.request_id.slice(0, 8) : requestedRef}`}
      className="pointer-events-none fixed bottom-0 right-0 top-14 z-40 flex w-full justify-end"
    >
      <div className="drawer-panel pointer-events-auto flex h-full w-full min-w-0 flex-col overflow-y-auto border-l border-line bg-bgw-bg shadow-[var(--shadow-modal)] lg:max-w-[min(1120px,calc(100vw_-_var(--app-sidebar-width,256px)))]">
        <div className="mx-auto flex w-full max-w-[1360px] flex-col gap-6 p-6 pb-16 lg:p-8">
        <header className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <button
              type="button"
              onClick={onClose}
              className="inline-flex w-fit items-center gap-1.5 text-caption font-medium text-bgw-muted transition-colors hover:text-bgw-ink"
            >
              <ArrowLeft size={16} />
              <span>Back to Usage &amp; Activity</span>
            </button>
            <div className="flex flex-wrap items-center gap-2">
              {positionLabel ? (
                <span className="font-mono text-caption tabular-nums text-bgw-muted">
                  {positionLabel}
                </span>
              ) : null}
              <div className="inline-flex items-center overflow-hidden rounded-lg border border-bgw-border bg-bgw-surface">
                <button
                  type="button"
                  onClick={() => onPrev?.()}
                  disabled={!onPrev}
                  aria-label="Previous request"
                  className="inline-flex items-center gap-1 border-r border-bgw-border px-2.5 py-1 text-caption font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle disabled:cursor-not-allowed disabled:opacity-40"
                >
                  <CaretLeft size={13} />
                  <span>Prev</span>
                </button>
                <button
                  type="button"
                  onClick={() => onNext?.()}
                  disabled={!onNext}
                  aria-label="Next request"
                  className="inline-flex items-center gap-1 px-2.5 py-1 text-caption font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle disabled:cursor-not-allowed disabled:opacity-40"
                >
                  <span>Next</span>
                  <CaretRight size={13} />
                </button>
              </div>
              {onDelete ? (
                <button
                  type="button"
                  onClick={onDelete}
                  aria-label="Delete request"
                  title="Delete request"
                  className="inline-flex h-7 w-7 items-center justify-center rounded-lg border border-bgw-border bg-bgw-surface text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink"
                >
                  <Trash size={14} />
                </button>
              ) : null}
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex min-w-0 flex-wrap items-center gap-2.5">
              <h1 className="min-w-0 break-all font-mono text-2xl font-bold tracking-tight text-bgw-ink">
                {requestedRef || row.model}
              </h1>
              <span
                className={cx(
                  "shrink-0 rounded px-2 py-0.5 font-mono text-caption font-semibold",
                  failed
                    ? "bg-[var(--color-neg-tint)] text-[var(--color-neg-ink)]"
                    : "bg-bgw-sage-soft text-bgw-sage",
                )}
              >
                {row.status === 0 ? "no response" : `${row.status} ${statusText(row.status)}`}
              </span>
              <span className="inline-flex shrink-0 items-center gap-1 rounded border border-bgw-border bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-ink">
                <Broadcast size={12} />
                <span>{row.streamed ? "streamed" : "buffered"}</span>
              </span>
              {row.protocol ? (
                <span className="shrink-0 rounded border border-bgw-border bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-ink">
                  {row.protocol}
                </span>
              ) : null}
              <span className="font-mono text-caption tabular-nums text-bgw-muted">{when(row.ts)}</span>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              {row.request_id ? (
                <CopyAction
                  value={row.request_id}
                  title="Copy full request UUID"
                  className="font-mono text-caption text-bgw-muted hover:text-bgw-ink"
                >
                  <span className="max-w-[10rem] truncate">{row.request_id.slice(0, 18)}</span>
                  <Copy size={14} />
                </CopyAction>
              ) : null}
              <CopyAction value={curlFor(baseUrl, endpoint, modelRef || row.model)} title="Copy as cURL">
                <Terminal size={15} />
                <span>Copy as cURL</span>
              </CopyAction>
              {replayTo ? (
                <Link
                  to={replayTo}
                  className="inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-bgw-primary px-3.5 py-1.5 text-caption font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover"
                >
                  <ArrowsClockwise size={15} />
                  <span>Replay in Playground</span>
                </Link>
              ) : (
                <span
                  aria-disabled="true"
                  className="inline-flex shrink-0 cursor-not-allowed items-center gap-1.5 rounded-lg bg-bgw-subtle px-3.5 py-1.5 text-caption font-semibold text-bgw-muted"
                >
                  <ArrowsClockwise size={15} />
                  <span>Replay in Playground</span>
                </span>
              )}
            </div>
          </div>
        </header>

        <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
          <MetricCard
            label="Total Latency"
            value={ms(row.latency_ms)}
            detail={
              failed
                ? "failed before generation"
                : measured
                  ? `TTFT ${ms(row.ttft_ms)} · gen ${ms(generation)}`
                  : "first-token timing not measured"
            }
          />
          <MetricCard
            label="Tokens (In → Out)"
            value={
              failed
                ? "—"
                : `${row.input_tokens.toLocaleString()} → ${row.output_tokens.toLocaleString()}`
            }
            detail={
              row.reasoning_tokens > 0 || row.reasoning_effort
                ? `${row.reasoning_tokens.toLocaleString()} reasoning · ${row.reasoning_effort ?? "unknown effort"}`
                : "no reasoning tokens"
            }
            tone="accent"
          />
          <MetricCard
            label="Finish Reason"
            value={row.finish_reason ?? "—"}
            detail={
              failed
                ? `${row.status || "no response"} · ${statusText(row.status)}`
                : row.streamed
                  ? `Streamed cleanly · ${row.status} ${statusText(row.status)}`
                  : `Buffered · ${row.status} ${statusText(row.status)}`
            }
            tone={failed ? "neg" : "pos"}
          />
          <MetricCard
            label="Billed Cost"
            value={usd(row.cost_micros, { dash: true })}
            detail={`${providerName ?? row.provider} · key ${keyName}`}
          />
        </div>

        <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
          <section aria-label="Latency breakdown" className="flex flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5 lg:col-span-7">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0">
                <h2 className="text-body font-bold text-bgw-ink">Latency Breakdown</h2>
                <p className="mt-0.5 font-mono text-caption tabular-nums text-bgw-muted">
                  {failed
                    ? "Request failed before a first token"
                    : measured
                      ? `First output ${ms(row.ttft_ms)} · generation ${ms(generation)}`
                      : "First-token timing was not recorded"}
                </p>
              </div>
              <span className="rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 py-1 font-mono text-caption font-semibold tabular-nums text-bgw-ink">
                {ms(row.latency_ms)} · {row.streamed ? "streamed" : "buffered"}
              </span>
            </div>

            <LatencyBreakdown
              latencyMs={row.latency_ms}
              ttftMs={row.ttft_ms}
              upstreamMs={row.upstream_ms}
              measured={measured}
              phased={phased}
              waitMs={waitMs}
              generation={generation}
              outputTokens={row.output_tokens}
            />
          </section>

          <section aria-label="Request context" className="flex flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5 lg:col-span-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-body font-bold text-bgw-ink">Request Context</h2>
              {inspectConnectionId ? (
                <Link
                  to={`/providers?inspect=${encodeURIComponent(inspectConnectionId)}`}
                  className="inline-flex items-center gap-1 text-caption font-semibold text-bgw-primary transition-colors hover:text-bgw-primary-hover"
                >
                  <span>Inspect provider</span>
                  <ArrowRight size={14} />
                </Link>
              ) : null}
            </div>

            <div className="grid grid-cols-2 gap-3 text-caption">
              <ContextCell label="Provider" value={providerName ?? row.provider} />
              <ContextCell label="API key" value={keyName} mono />
              <ContextCell
                label="Endpoint"
                value={`${row.method} ${endpoint}`}
                mono
                span
                wrap
              />
              <div className="col-span-2 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2.5">
                <div className="min-w-0">
                  <div className="text-caption text-bgw-muted">Protocol</div>
                  <div className="mt-0.5 break-all font-mono text-caption font-semibold text-bgw-ink">
                    {row.protocol ?? "—"}
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="rounded border border-bgw-border bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-muted">
                    cache {row.cache_read_tokens.toLocaleString()} read
                    {" · "}
                    {row.cache_write_tokens.toLocaleString()} write
                  </span>
                  <span
                    className="max-w-[9rem] truncate rounded border border-bgw-border bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-muted"
                    title={row.connection_id ?? "no connection"}
                  >
                    conn {row.connection_id ?? "—"}
                  </span>
                  <span
                    className="rounded border border-bgw-border bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-muted"
                    title={row.request_id || "no request id"}
                  >
                    req {row.request_id ? row.request_id.slice(0, 8) : "—"}
                  </span>
                </div>
              </div>
              {failed ? (
                <div
                  role="alert"
                  className="col-span-2 break-words rounded-xl border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-3 py-2 text-caption leading-relaxed text-[var(--color-neg-ink)]"
                >
                  {row.error ?? `upstream answered ${row.status} ${statusText(row.status)}`}
                </div>
              ) : null}
            </div>
          </section>
        </div>

        <section aria-label="Routing and combo resolution" className="flex flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2.5">
              <h2 className="text-body font-bold text-bgw-ink">Routing &amp; Combo Resolution</h2>
              <span
                className={cx(
                  "rounded px-2 py-0.5 font-mono text-caption font-semibold",
                  route.length > 0
                    ? "bg-bgw-amber-soft text-bgw-amber"
                    : "bg-bgw-subtle text-bgw-muted",
                )}
              >
                {route.length > 0 ? `combo · ${route.length} hops` : "direct route"}
              </span>
            </div>
            <span className="font-mono text-caption text-bgw-muted">
              {row.method} {endpoint}
            </span>
          </div>

          <div className="grid grid-cols-1 gap-3 text-caption lg:grid-cols-3">
            <div className="flex min-w-0 flex-col gap-1 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
              <div className="font-mono text-caption text-bgw-muted">1. REQUESTED MODEL</div>
              <div className="break-all font-mono font-semibold text-bgw-ink">
                {requestedRef || row.model}
              </div>
              <div className="mt-0.5 break-all font-mono text-caption text-bgw-muted">
                {sameAs ? `same as ${sameAs}` : `key ${keyName}`}
              </div>
            </div>

            <div className="flex min-w-0 flex-col gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
              <div className="font-mono text-caption text-bgw-muted">
                {route.length > 0
                  ? `2. RESOLVED THROUGH (${route.length} ${route.length === 1 ? "CANDIDATE" : "CANDIDATES"})`
                  : "2. RESOLVED THROUGH"}
              </div>
              {route.length > 0 ? (
                <div className="flex max-h-40 flex-col gap-1 overflow-y-auto font-mono text-caption">
                  {route.map((step, index) => {
                    const selected = step === resolvedRef || step === routedTo;
                    return (
                      <div
                        key={`${index}-${step}`}
                        title={step}
                        className={cx(
                          "flex items-center justify-between gap-2 rounded border px-2 py-1",
                          selected
                            ? "border-bgw-sage/30 bg-bgw-sage-soft font-semibold text-bgw-sage"
                            : "border-bgw-border bg-bgw-surface text-bgw-muted",
                        )}
                      >
                        <span className="truncate">{step}</span>
                        {selected ? <span className="shrink-0 text-caption">Selected</span> : null}
                      </div>
                    );
                  })}
                </div>
              ) : (
                <div className="break-all font-mono text-caption leading-relaxed text-bgw-muted">
                  No combo candidates — the request was dispatched straight to its target.
                </div>
              )}
            </div>

            <div className="flex min-w-0 flex-col gap-1 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
              <div className="font-mono text-caption text-bgw-muted">3. ROUTED &amp; DISPATCHED</div>
              <div
                className={cx(
                  "break-all font-mono font-semibold",
                  failed ? "text-[var(--color-neg-ink)]" : "text-bgw-sage",
                )}
              >
                {routedTo || resolvedRef || row.model}
              </div>
              <div className="mt-0.5 break-all font-mono text-caption text-bgw-muted">
                {resolvedRef && resolvedRef !== routedTo
                  ? `dispatched as ${resolvedRef}`
                  : `served by ${providerName ?? row.provider}`}
              </div>
              <div className="mt-0.5 truncate font-mono text-caption text-bgw-muted">
                {row.connection_id ?? "no connection"}
              </div>
            </div>
          </div>
        </section>

        <section className="overflow-hidden rounded-2xl border border-bgw-border bg-bgw-surface">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-bgw-border px-4 py-3 sm:px-5">
            <div
              role="tablist"
              aria-label="Request trace"
              className="inline-flex flex-wrap items-center gap-1 rounded-xl border border-bgw-border bg-bgw-subtle p-1 text-caption font-medium"
            >
              {TRACE_TABS.map((entry) => (
                <button
                  key={entry.id}
                  type="button"
                  role="tab"
                  aria-selected={tab === entry.id}
                  onClick={() => setTab(entry.id)}
                  className={cx(
                    "rounded-lg px-3 py-1 transition-colors",
                    tab === entry.id
                      ? "bg-bgw-surface font-semibold text-bgw-ink"
                      : "text-bgw-muted hover:text-bgw-ink",
                  )}
                >
                  {entry.label}
                </button>
              ))}
            </div>
            {tab !== "replay" ? (
              <CopyAction
                value={copyJson}
                title="Copy JSON"
                disabled={copyJson.length === 0}
              >
                <Copy size={14} />
                <span>Copy JSON</span>
              </CopyAction>
            ) : null}
          </div>

          <div className="p-4 sm:p-5">
            {tab === "request" ? (
              row.request_id ? (
                <RequestPayloadPanel
                  requestId={row.request_id}
                  endpoint={endpoint}
                  contextWindow={contextWindow}
                  inputTokens={row.input_tokens}
                  cachedTokens={row.cache_read_tokens}
                />
              ) : (
                <TraceCallout
                  title="No captured request payload"
                  body="This event has no request id, so its wire payload cannot be looked up."
                />
              )
            ) : null}

            {tab === "response" ? (
              row.request_id ? (
                <ResponsePayloadPanel requestId={row.request_id} endpoint={endpoint} />
              ) : (
                <TraceCallout
                  title="No captured response body"
                  body="This event has no request id, so its wire payload cannot be looked up."
                />
              )
            ) : null}

            {tab === "metadata" ? (
              <div className="flex flex-col gap-4">
                <dl className="grid grid-cols-1 gap-3 text-caption sm:grid-cols-2 lg:grid-cols-3">
                  {[
                    ["Request ID", row.request_id || "—"],
                    ["Recorded", when(row.ts)],
                    ["Status", row.status === 0 ? "no response" : `${row.status} ${statusText(row.status)}`],
                    ["Protocol", row.protocol ?? "—"],
                    ["Method", row.method],
                    ["Endpoint", endpoint],
                    ["Requested model", requestedRef || row.model],
                    ["Routed model", routedTo || "—"],
                    ["Resolved ref", resolvedRef || "—"],
                    ["Provider", providerName ?? row.provider],
                    ["API key", keyName],
                    ["Connection", row.connection_id ?? "—"],
                    ["Session", row.session_id ?? "—"],
                    ["Cache", `${row.cache_read_tokens.toLocaleString()} read · ${row.cache_write_tokens.toLocaleString()} write`],
                    ["Reasoning", row.reasoning_effort ?? (row.reasoning_tokens > 0 ? `${row.reasoning_tokens.toLocaleString()} tokens` : "—")],
                    ["Latency", `${ms(row.latency_ms)} · TTFT ${ms(row.ttft_ms)} · upstream ${ms(row.upstream_ms)}`],
                    ["Tokens", `${row.input_tokens.toLocaleString()} in → ${row.output_tokens.toLocaleString()} out`],
                    ["Billed cost", usd(row.cost_micros, { dash: true })],
                  ].map(([label, value]) => (
                    <div
                      key={label}
                      className="flex min-w-0 flex-col gap-0.5 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2"
                    >
                      <dt className="text-caption text-bgw-muted">{label}</dt>
                      <dd className="break-all font-mono text-caption font-semibold text-bgw-ink">
                        {value}
                      </dd>
                    </div>
                  ))}
                </dl>
                <AttemptsBlock
                  requestId={row.request_id}
                  attempts={attempts}
                  isPending={detail.isPending}
                  isError={detail.isError}
                  error={detail.error}
                  onRetry={() => void detail.refetch()}
                />
              </div>
            ) : null}

            {tab === "replay" ? (
              row.request_id ? (
                <ReplayPanel requestId={row.request_id} originalModel={requestedRef || row.model} />
              ) : (
                <TraceCallout
                  title="Replay needs a recorded request"
                  body="Replays resend a captured request; this event has no request id to replay."
                />
              )
            ) : null}
          </div>
        </section>
        </div>
      </div>
    </div>
  );
}

function MetricCard({
  label,
  value,
  detail,
  tone = "default",
}: {
  label: string;
  value: string;
  detail: string;
  tone?: "default" | "accent" | "pos" | "neg";
}) {
  return (
    <div className="flex min-w-0 flex-col justify-between gap-1.5 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
      <span className="text-caption text-bgw-muted">{label}</span>
      <span
        className={cx(
          "break-all font-mono text-lg font-bold tabular-nums sm:text-xl lg:text-2xl",
          tone === "accent" && "text-bgw-primary",
          tone === "pos" && "text-bgw-sage",
          tone === "neg" && "text-[var(--color-neg-ink)]",
          tone === "default" && "text-bgw-ink",
        )}
      >
        {value}
      </span>
      <span className="break-words font-mono text-caption tabular-nums text-bgw-muted">
        {detail}
      </span>
    </div>
  );
}

function ContextCell({
  label,
  value,
  note,
  mono,
  span,
  wrap,
}: {
  label: string;
  value: string;
  note?: string;
  mono?: boolean;
  span?: boolean;
  wrap?: boolean;
}) {
  return (
    <div
      className={cx(
        "min-w-0 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2.5",
        span && "col-span-2",
      )}
    >
      <div className="text-caption text-bgw-muted">{label}</div>
      <div
        className={cx(
          "mt-1 font-mono text-caption font-semibold text-bgw-ink",
          mono && "tabular-nums",
          wrap ? "break-all" : "truncate",
        )}
        title={value}
      >
        {value}
      </div>
      {note ? <div className="mt-0.5 truncate font-mono text-caption text-bgw-muted">{note}</div> : null}
    </div>
  );
}

function CopyAction({
  value,
  title,
  children,
  className,
  disabled,
}: {
  value: string;
  title: string;
  children: ReactNode;
  className?: string;
  disabled?: boolean;
}) {
  const [copied, copy] = useCopy();
  const done = copied === value && value.length > 0;
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      disabled={disabled}
      onClick={() => copy(value)}
      className={cx(
        "inline-flex items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-surface px-2.5 py-1.5 text-caption font-semibold text-bgw-ink transition-colors hover:bg-bgw-subtle disabled:cursor-not-allowed disabled:opacity-50",
        className,
      )}
    >
      {done ? <Check size={14} weight="bold" /> : null}
      {children}
    </button>
  );
}

function TraceCallout({ title, body }: { title: string; body: string }) {
  return (
    <div className="rounded-xl border border-bgw-border bg-bgw-elevated px-4 py-4">
      <p className="text-body font-semibold text-bgw-ink">{title}</p>
      <p className="mt-1 max-w-[62ch] text-caption leading-relaxed text-bgw-muted">{body}</p>
    </div>
  );
}

function AttemptsBlock({
  requestId,
  attempts,
  isPending,
  isError,
  error,
  onRetry,
}: {
  requestId: string;
  attempts: RequestAttempt[];
  isPending: boolean;
  isError: boolean;
  error: unknown;
  onRetry: () => void;
}) {
  if (!requestId) return null;
  const maxLatency = attempts.reduce((max, attempt) => Math.max(max, attempt.latency_ms), 0);
  return (
    <section aria-label="Attempts" className="flex flex-col gap-2">
      <div className="flex items-baseline justify-between gap-2">
        <h3 className="text-body font-bold text-bgw-ink">Attempts</h3>
        {attempts.length > 1 ? (
          <span className="font-mono text-caption text-bgw-muted">
            {attempts.length} in dispatch order
          </span>
        ) : null}
      </div>
      {isError ? (
        <ErrorNote error={error} onRetry={onRetry} />
      ) : isPending ? (
        <div
          aria-hidden
          className="h-14 animate-pulse rounded-xl border border-bgw-border bg-bgw-elevated"
        />
      ) : attempts.length === 0 ? (
        <p className="rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2 text-caption text-bgw-muted">
          No dispatch attempts were recorded for this request.
        </p>
      ) : (
        <ol className="flex flex-col gap-2">
          {attempts.map((attempt, index) => {
            const attemptFailed =
              attempt.status === 0 || attempt.status >= 400 || attempt.error !== null;
            const { provider, id } = splitRef(attempt.model);
            const served = !attemptFailed && index === attempts.length - 1;
            const nextAttempt = attempts[index + 1];
            const barPct =
              maxLatency > 0
                ? Math.max(4, Math.min(100, (attempt.latency_ms / maxLatency) * 100))
                : 0;
            return (
              <li
                key={attempt.attempt}
                className="flex flex-col gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2"
              >
                <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-caption">
                  <span className="font-mono tabular-nums text-bgw-muted">#{attempt.attempt}</span>
                  <span className="min-w-0 flex-1 truncate font-mono text-bgw-ink">
                    <span className="text-bgw-muted">{provider ?? attempt.provider}/</span>
                    {id}
                  </span>
                  <span
                    className={cx(
                      "rounded px-1.5 py-0.5 font-mono text-caption font-semibold tabular-nums",
                      attemptFailed
                        ? "bg-[var(--color-neg-tint)] text-[var(--color-neg-ink)]"
                        : "bg-bgw-sage-soft text-bgw-sage",
                    )}
                    title={
                      attempt.status === 0
                        ? "no response: transport failure or open breaker"
                        : statusText(attempt.status)
                    }
                  >
                    {attempt.status || "err"}
                  </span>
                  <span className="font-mono tabular-nums text-bgw-muted">
                    {ms(attempt.latency_ms)}
                  </span>
                  {served ? <span className="text-caption text-bgw-muted">served</span> : null}
                </div>
                {maxLatency > 0 ? (
                  <div
                    aria-hidden
                    className="h-1 overflow-hidden rounded-full bg-bgw-subtle"
                  >
                    <div
                      className={cx(
                        "h-full rounded-full",
                        attemptFailed ? "bg-[var(--color-neg-fill)]" : "bg-bgw-sage",
                      )}
                      style={{ width: `${barPct}%` }}
                    />
                  </div>
                ) : null}
                {attemptFailed && attempt.error ? (
                  <p className="break-words text-caption leading-relaxed text-[var(--color-neg-ink)]">
                    {attempt.error}
                  </p>
                ) : null}
                {attemptFailed && nextAttempt ? (
                  <p className="font-mono text-caption text-bgw-muted">
                    fell back to {attemptTargetName(nextAttempt)}
                  </p>
                ) : null}
              </li>
            );
          })}
        </ol>
      )}
    </section>
  );
}

export function tokensPerSecondLabel(
  outputTokens: number | null | undefined,
  generationMs: number | null | undefined,
): string | null {
  if (!outputTokens || !generationMs || outputTokens <= 0 || generationMs <= 0) return null;
  const rate = Math.round(outputTokens / (generationMs / 1000));
  return rate > 0 && Number.isFinite(rate) ? `${rate} tok/s` : null;
}

function ReplayPanel({
  requestId,
  originalModel,
}: {
  requestId: string;
  originalModel: string;
}) {
  const [model, setModel] = useState("");
  const replay = useMutation({
    mutationFn: (target: string) => replayRequest(requestId, target),
  });
  const result = replay.data;
  return (
    <div className="flex flex-col gap-3">
      <p className="max-w-[70ch] text-caption leading-relaxed text-bgw-muted">
        Sends the captured request again through this gateway against another model. The replay is
        recorded as its own request, tagged{" "}
        <span className="font-mono text-bgw-ink">replay_of={requestId.slice(0, 8)}</span>.
      </p>
      <div className="flex flex-wrap items-end gap-2">
        <label className="block min-w-[12rem] flex-1">
          <span className="mb-1 block text-caption text-bgw-muted">Target model</span>
          <ModelSelect
            value={model}
            onChange={setModel}
            ariaLabel="Replay target model"
            allowEmpty="Pick a model to replay against"
          />
        </label>
        <button
          type="button"
          disabled={!model || replay.isPending}
          onClick={() => {
            if (model) replay.mutate(model);
          }}
          className="inline-flex items-center gap-1.5 rounded-lg bg-bgw-primary px-3.5 py-1.5 text-caption font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover disabled:cursor-not-allowed disabled:opacity-50"
        >
          <ArrowsClockwise size={14} />
          <span>{replay.isPending ? "Replaying…" : "Replay"}</span>
        </button>
      </div>
      {replay.isError ? (
        <ErrorNote
          error={replay.error}
          title="Replay failed"
          onRetry={model ? () => replay.mutate(model) : undefined}
        />
      ) : null}
      {result ? (
        <div className="flex flex-col gap-2">
          <div className="flex flex-wrap items-center gap-2 text-caption text-bgw-muted">
            <span
              className={cx(
                "rounded px-1.5 py-0.5 font-mono text-caption font-semibold",
                result.status >= 400
                  ? "bg-[var(--color-neg-tint)] text-[var(--color-neg-ink)]"
                  : "bg-bgw-sage-soft text-bgw-sage",
              )}
            >
              {result.status}
            </span>
            <span className="font-mono text-bgw-ink">{result.model}</span>
            {result.original_model && result.original_model !== result.model ? (
              <span>
                was <span className="font-mono">{result.original_model}</span>
              </span>
            ) : null}
            {result.request_id ? (
              <>
                <span
                  title={result.request_id}
                  className="max-w-[14rem] truncate rounded border border-bgw-border bg-bgw-subtle px-2 py-0.5 font-mono text-caption"
                >
                  new request {result.request_id.slice(0, 8)}
                </span>
                <Link
                  to="/activity"
                  title="Replays are newest first in the request log"
                  className="inline-flex items-center gap-1 rounded border border-bgw-border px-2 py-0.5 text-caption text-bgw-muted transition-colors hover:text-bgw-ink"
                >
                  <span>Open in request log</span>
                  <ArrowRight size={12} />
                </Link>
              </>
            ) : null}
          </div>
          <div className="grid gap-2 lg:grid-cols-2">
            <ReplayBody
              label={`Original · ${result.original_model ?? originalModel}`}
              text={replayBodyText(result.original_response)}
            />
            <ReplayBody label={`Replay · ${result.model}`} text={replayBodyText(result.response)} />
          </div>
        </div>
      ) : null}
    </div>
  );
}

function ReplayBody({ label, text }: { label: string; text: string }) {
  return (
    <div className="flex min-w-0 flex-col overflow-hidden rounded-xl border border-bgw-border bg-bgw-elevated">
      <div className="flex items-center justify-between gap-2 border-b border-bgw-border px-3 py-1.5">
        <span className="min-w-0 truncate text-caption font-semibold text-bgw-ink">{label}</span>
      </div>
      {text ? (
        <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words px-3 py-2 font-mono text-caption leading-relaxed text-bgw-muted">
          {text}
        </pre>
      ) : (
        <p className="px-3 py-2 text-caption text-bgw-muted">(no body)</p>
      )}
    </div>
  );
}

function LatencyBreakdown({
  latencyMs,
  ttftMs,
  upstreamMs,
  measured,
  phased,
  waitMs,
  generation,
  outputTokens,
}: {
  latencyMs: number;
  ttftMs: number;
  upstreamMs: number;
  measured: boolean;
  phased: boolean;
  waitMs: number;
  generation: number;
  outputTokens: number;
}): ReactNode {
  if (!measured || latencyMs <= 0) {
    return (
      <div className="rounded-xl border border-dashed border-bgw-border bg-bgw-elevated px-4 py-6 text-caption leading-relaxed text-bgw-muted">
        This request has no usable first-token timing, so the connect, model and generation phases
        cannot be separated. Failed and unrouted requests stop before generation begins.
      </div>
    );
  }

  const segments = phased
    ? [
        { label: "connect + headers", value: upstreamMs, color: "bg-bgw-primary" },
        { label: "model → first token", value: waitMs, color: "bg-bgw-ink" },
        { label: "generation", value: generation, color: "bg-bgw-sage" },
      ]
    : [
        { label: "first output", value: ttftMs, color: "bg-bgw-primary" },
        { label: "generation", value: generation, color: "bg-bgw-sage" },
      ];

  return (
    <div className="flex flex-col gap-3">
      <div aria-hidden className="flex h-3 w-full gap-0.5 overflow-hidden rounded-full bg-bgw-subtle">
        {segments.map((segment) => (
          <div
            key={segment.label}
            className={cx("h-full", segment.color)}
            style={{ width: `${Math.max(0, (segment.value / latencyMs) * 100)}%` }}
            title={`${segment.label}: ${ms(segment.value)}`}
          />
        ))}
      </div>

      <div className="flex flex-col gap-2 text-caption">
        {segments.map((segment) => {
          const share = latencyMs > 0 ? (segment.value / latencyMs) * 100 : 0;
          const segmentRate =
            segment.label === "generation"
              ? tokensPerSecondLabel(outputTokens, segment.value)
              : null;
          return (
            <div
              key={segment.label}
              className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2"
            >
              <div className="flex min-w-0 items-center gap-2.5">
                <span aria-hidden className={cx("h-2.5 w-2.5 shrink-0 rounded-full", segment.color)} />
                <span className="font-medium text-bgw-ink">{segment.label}</span>
              </div>
              <div className="flex flex-wrap items-center gap-3 font-mono tabular-nums">
                <span className="text-bgw-muted">
                  {share.toFixed(1)}%{segmentRate ? ` · ${segmentRate}` : ""}
                </span>
                <span
                  className={cx(
                    "font-semibold",
                    segment.label === "generation" ? "text-bgw-sage" : "text-bgw-ink",
                  )}
                >
                  {ms(segment.value)}
                </span>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

function attemptTargetName(attempt: RequestAttempt): string {
  const { provider, id } = splitRef(attempt.model);
  return `${provider ?? attempt.provider}/${id}`;
}

export function curlFor(baseUrl: string, endpoint: string, model: string): string {
  const base = baseUrl.replace(/\/$/, "");
  if (endpoint === "/v1/messages") {
    return `curl -s ${base}/v1/messages -H "x-api-key: sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","max_tokens":64,"messages":[{"role":"user","content":"ping"}]}'`;
  }
  if (endpoint === "/v1/responses") {
    return `curl -s ${base}/v1/responses -H "Authorization: Bearer sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","input":"ping","store":false}'`;
  }
  if (endpoint === "/v1/embeddings") {
    return `curl -s ${base}/v1/embeddings -H "Authorization: Bearer sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","input":"ping"}'`;
  }
  return `curl -s ${base}/v1/chat/completions -H "Authorization: Bearer sk-rr-..." -H "content-type: application/json" -d '{"model":"${model}","messages":[{"role":"user","content":"ping"}]}'`;
}
