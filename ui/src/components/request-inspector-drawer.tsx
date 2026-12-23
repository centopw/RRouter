import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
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
import { Tile, TileGrid } from "./molecules/Tile";
import { CAPTURE_MISSING_BODY, useCapture, useCaptureText } from "./capture-viewer";
import { RequestPayloadPanel, ResponsePayloadPanel, resolveDialect } from "./payload-inspector";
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
import { parsePayload, parseResponse } from "../lib/payload-model";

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

  const capture = useCapture(row.request_id || null);
  const requestBody = capture.data?.request_body ?? "";
  const responseBody = capture.data?.response_body ?? "";
  const captureDialect = resolveDialect(capture.data?.request_anatomy ?? null, endpoint);
  const requestDoc = useMemo(
    () =>
      parsePayload(requestBody, {
        dialectHint: captureDialect,
        truncated: Boolean(capture.data?.request_truncated),
      }),
    [requestBody, captureDialect, capture.data?.request_truncated],
  );
  const responseDoc = useMemo(
    () =>
      parseResponse(responseBody, {
        dialectHint: captureDialect,
        truncated: Boolean(capture.data?.response_truncated),
      }),
    [responseBody, captureDialect, capture.data?.response_truncated],
  );
  const messageCount =
    requestDoc.parsed && requestDoc.turns.length > 0 ? requestDoc.turns.length : null;
  const responseText = responseDoc.blocks
    .flatMap((block) => (block.kind === "text" ? [block.text] : []))
    .join("\n\n");
  const responsePreview =
    responseText.length > 900 ? `${responseText.slice(0, 900)}…` : responseText;
  const toolCalls = responseDoc.blocks.flatMap((block) =>
    block.kind === "tool_call" ? [block.name] : [],
  );
  const finishReason = row.finish_reason ?? responseDoc.finish ?? null;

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

  const captureUnavailable = capture.data && !capture.data.captured;
  const captureEmpty = responseBody.trim() === "";

  return (
    <div
      role="dialog"
      aria-label={`Request ${row.request_id ? row.request_id.slice(0, 8) : requestedRef}`}
      className="pointer-events-none fixed bottom-0 right-0 top-14 z-40 flex w-full justify-end"
    >
      <div className="drawer-panel pointer-events-auto flex h-full w-full min-w-0 flex-col overflow-y-auto bg-bg shadow-[var(--shadow-modal)] lg:max-w-[min(1120px,calc(100vw_-_var(--app-sidebar-width,256px)))]">
        <div className="mx-auto flex w-full max-w-[1360px] flex-col gap-5 p-4 pb-16 sm:p-6 lg:p-8">
          <header className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <button
                type="button"
                onClick={onClose}
                className="inline-flex w-fit max-sm:min-h-11 items-center gap-1.5 text-small font-medium text-muted transition-colors hover:text-fg"
              >
                <ArrowLeft size={16} />
                <span>Back to Usage &amp; Activity</span>
              </button>
              <div className="flex flex-wrap items-center gap-2">
                {positionLabel ? (
                  <span className="text-small tabular-nums text-muted">{positionLabel}</span>
                ) : null}
                <div className="inline-flex items-center gap-1 rounded-full bg-surface-3 p-0.5">
                  <button
                    type="button"
                    onClick={() => onPrev?.()}
                    disabled={!onPrev}
                    aria-label="Previous request"
                    className="inline-flex max-sm:min-h-11 items-center gap-1 rounded-full px-2.5 max-sm:px-3.5 py-1 text-small font-medium text-fg transition-colors hover:bg-surface disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    <CaretLeft size={13} />
                    <span>Prev</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onNext?.()}
                    disabled={!onNext}
                    aria-label="Next request"
                    className="inline-flex max-sm:min-h-11 items-center gap-1 rounded-full px-2.5 max-sm:px-3.5 py-1 text-small font-medium text-fg transition-colors hover:bg-surface disabled:cursor-not-allowed disabled:opacity-40"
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
                    className="inline-flex size-8 max-sm:size-11 items-center justify-center rounded-full bg-surface-3 text-muted transition-colors hover:bg-surface hover:text-fg"
                  >
                    <Trash size={14} />
                  </button>
                ) : null}
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex min-w-0 flex-wrap items-center gap-2.5">
                <h1 className="min-w-0 break-all font-mono text-2xl font-bold tracking-tight text-fg">
                  {requestedRef || row.model}
                </h1>
                <span
                  className={cx(
                    "shrink-0 rounded-full px-2 py-0.5 font-mono text-small font-semibold",
                    failed ? "bg-neg-tint text-neg-ink" : "bg-pos-tint text-pos-ink",
                  )}
                >
                  {row.status === 0 ? "no response" : `${row.status} ${statusText(row.status)}`}
                </span>
                <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-surface-3 px-2 py-0.5 font-mono text-small text-fg">
                  <Broadcast size={12} />
                  <span>{row.streamed ? "streamed" : "buffered"}</span>
                </span>
                {row.protocol ? (
                  <span className="shrink-0 rounded-full bg-surface-3 px-2 py-0.5 font-mono text-small text-fg">
                    {row.protocol}
                  </span>
                ) : null}
                <span className="text-small tabular-nums text-muted">{when(row.ts)}</span>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                {row.request_id ? (
                  <CopyAction
                    value={row.request_id}
                    title="Copy full request UUID"
                    className="font-mono text-small text-muted hover:text-fg"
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
                    className="inline-flex shrink-0 max-sm:min-h-11 items-center gap-1.5 rounded-full bg-accent px-3.5 py-1.5 text-small font-semibold text-accent-ink transition-colors hover:bg-accent-hover"
                  >
                    <ArrowsClockwise size={15} />
                    <span>Replay in Playground</span>
                  </Link>
                ) : (
                  <span
                    aria-disabled="true"
                    className="inline-flex shrink-0 max-sm:min-h-11 cursor-not-allowed items-center gap-1.5 rounded-full bg-surface-3 px-3.5 py-1.5 text-small font-semibold text-muted"
                  >
                    <ArrowsClockwise size={15} />
                    <span>Replay in Playground</span>
                  </span>
                )}
              </div>
            </div>
          </header>

          <TileGrid className="gap-3">
            <Tile title="What was asked" span="col-span-12 lg:col-span-5">
              <div className="grid grid-cols-1 gap-x-5 gap-y-3 sm:grid-cols-2">
                <Field label="Endpoint" value={`${row.method} ${endpoint}`} mono wrap />
                <Field label="Model asked for" value={requestedRef || row.model} mono wrap />
                <Field
                  label="Messages"
                  value={
                    messageCount === null
                      ? "—"
                      : `${messageCount} ${messageCount === 1 ? "message" : "messages"}`
                  }
                />
                <Field
                  label="Input tokens"
                  value={failed ? "—" : row.input_tokens.toLocaleString()}
                />
                <Field label="Protocol" value={row.protocol ?? "—"} mono />
              </div>
            </Tile>

            <Tile title="What came back" span="col-span-12 lg:col-span-7">
              <div className="flex flex-col gap-4">
                <div className="grid grid-cols-2 gap-x-5 gap-y-3 sm:grid-cols-3">
                  <Field
                    label="Status"
                    value={row.status === 0 ? "no response" : `${row.status} ${statusText(row.status)}`}
                  />
                  <Field
                    label="Output tokens"
                    value={failed ? "—" : row.output_tokens.toLocaleString()}
                  />
                  <Field label="Finish reason" value={finishReason ?? "—"} mono />
                  <Field
                    label="Reasoning"
                    value={
                      row.reasoning_tokens > 0 || row.reasoning_effort
                        ? `${row.reasoning_tokens.toLocaleString()} reasoning · ${row.reasoning_effort ?? "unknown effort"}`
                        : "no reasoning tokens"
                    }
                  />
                </div>

                <div className="rounded-xl bg-surface-3 px-3 py-3">
                  {!row.request_id ? (
                    <p className="text-small text-muted">
                      This event has no request id, so its response body cannot be looked up.
                    </p>
                  ) : capture.isPending ? (
                    <div aria-hidden className="h-16 animate-pulse rounded-lg bg-surface" />
                  ) : capture.isError ? (
                    <p className="text-small text-neg-ink">
                      The stored response body could not be loaded for this request.
                    </p>
                  ) : captureUnavailable ? (
                    <p className="text-small text-muted">
                      {CAPTURE_MISSING_BODY}{" "}
                      <Link
                        to="/settings/runtime"
                        className="inline-flex max-sm:min-h-11 items-center font-semibold text-accent transition-colors hover:text-accent-hover"
                      >
                        Open Settings › Runtime
                      </Link>
                    </p>
                  ) : captureEmpty ? (
                    <p className="text-small text-muted">
                      Capture stored an empty response body: nothing came back on the wire for this
                      request.
                    </p>
                  ) : responseDoc.error ? (
                    <p className="break-words text-small text-neg-ink">{responseDoc.error}</p>
                  ) : responsePreview ? (
                    <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-words font-mono text-small leading-relaxed text-fg">
                      {responsePreview}
                    </pre>
                  ) : (
                    <p className="text-small text-muted">
                      No assistant content could be parsed from this body.
                    </p>
                  )}
                  {toolCalls.length > 0 ? (
                    <div className="mt-2 flex flex-wrap items-center gap-1.5">
                      <span className="text-small text-muted">tool calls</span>
                      {toolCalls.map((name, index) => (
                        <span
                          key={`${index}-${name}`}
                          className="rounded-full bg-surface px-2 py-0.5 font-mono text-small text-fg"
                        >
                          {name}
                        </span>
                      ))}
                    </div>
                  ) : null}
                </div>
              </div>
            </Tile>

            <Tile
              title="How it was routed"
              span="col-span-12"
              aside={
                <div className="flex flex-wrap items-center justify-end gap-2">
                  <span
                    className={cx(
                      "rounded-full px-2 py-0.5 font-mono text-small font-semibold",
                      route.length > 0 ? "bg-warn-tint text-warn-ink" : "bg-surface-3 text-muted",
                    )}
                  >
                    {route.length > 0 ? `combo · ${route.length} hops` : "direct route"}
                  </span>
                  {inspectConnectionId ? (
                    <Link
                      to={`/providers?inspect=${encodeURIComponent(inspectConnectionId)}`}
                      className="inline-flex max-sm:min-h-11 items-center gap-1 text-small font-semibold text-accent transition-colors hover:text-accent-hover"
                    >
                      <span>Inspect provider</span>
                      <ArrowRight size={14} />
                    </Link>
                  ) : null}
                </div>
              }
            >
              <section aria-label="Routing and combo resolution" className="flex flex-col gap-5">
                <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
                  <div className="flex min-w-0 flex-col gap-1">
                    <div className="font-mono text-small text-muted">1. REQUESTED MODEL</div>
                    <div className="break-all font-mono font-semibold text-fg">
                      {requestedRef || row.model}
                    </div>
                    <div className="mt-0.5 break-all font-mono text-small text-muted">
                      {sameAs ? `same as ${sameAs}` : `key ${keyName}`}
                    </div>
                  </div>

                  <div className="flex min-w-0 flex-col gap-1.5">
                    <div className="font-mono text-small text-muted">
                      {route.length > 0
                        ? `2. RESOLVED THROUGH (${route.length} ${route.length === 1 ? "CANDIDATE" : "CANDIDATES"})`
                        : "2. RESOLVED THROUGH"}
                    </div>
                    {route.length > 0 ? (
                      <div className="flex max-h-40 flex-col gap-1 overflow-y-auto font-mono text-small">
                        {route.map((step, index) => {
                          const selected = step === resolvedRef || step === routedTo;
                          return (
                            <div
                              key={`${index}-${step}`}
                              title={step}
                              className={cx(
                                "flex items-center justify-between gap-2 rounded-lg px-2 py-1",
                                selected
                                  ? "bg-pos-tint font-semibold text-pos-ink"
                                  : "text-muted",
                              )}
                            >
                              <span className="truncate">{step}</span>
                              {selected ? <span className="shrink-0 text-small">Selected</span> : null}
                            </div>
                          );
                        })}
                      </div>
                    ) : (
                      <div className="break-all font-mono text-small leading-relaxed text-muted">
                        No combo candidates — the request was dispatched straight to its target.
                      </div>
                    )}
                  </div>

                  <div className="flex min-w-0 flex-col gap-1">
                    <div className="font-mono text-small text-muted">3. ROUTED &amp; DISPATCHED</div>
                    <div
                      className={cx(
                        "break-all font-mono font-semibold",
                        failed ? "text-neg-ink" : "text-pos-ink",
                      )}
                    >
                      {routedTo || resolvedRef || row.model}
                    </div>
                    <div className="mt-0.5 break-all font-mono text-small text-muted">
                      {resolvedRef && resolvedRef !== routedTo
                        ? `dispatched as ${resolvedRef}`
                        : `served by ${providerName ?? row.provider}`}
                    </div>
                    <div className="mt-0.5 truncate font-mono text-small text-muted">
                      {row.connection_id ?? "no connection"}
                    </div>
                  </div>
                </div>

                <AttemptsBlock
                  requestId={row.request_id}
                  attempts={attempts}
                  isPending={detail.isPending}
                  isError={detail.isError}
                  error={detail.error}
                  onRetry={() => void detail.refetch()}
                />

                <section
                  aria-label="Request context"
                  className="grid grid-cols-1 gap-x-5 gap-y-3 sm:grid-cols-2 lg:grid-cols-4"
                >
                  <Field label="Provider" value={providerName ?? row.provider} />
                  <Field label="API key" value={keyName} mono />
                  <Field
                    label="Connection"
                    value={row.connection_id ?? "—"}
                    mono
                    title={row.connection_id ?? "no connection"}
                  />
                  <Field
                    label="Request"
                    value={row.request_id ? row.request_id.slice(0, 8) : "—"}
                    mono
                    title={row.request_id || "no request id"}
                  />
                  <Field label="Session" value={row.session_id ?? "—"} mono />
                </section>

                {failed ? (
                  <div
                    role="alert"
                    className="break-words rounded-xl bg-neg-tint px-3 py-2 text-small leading-relaxed text-neg-ink"
                  >
                    {row.error ?? `upstream answered ${row.status} ${statusText(row.status)}`}
                  </div>
                ) : null}
              </section>
            </Tile>

            <Tile
              title="Timing & cost"
              span="col-span-12"
              aside={
                <span className="font-mono tabular-nums">
                  {ms(row.latency_ms)} · {row.streamed ? "streamed" : "buffered"}
                </span>
              }
            >
              <section aria-label="Latency breakdown" className="flex flex-col gap-5">
                <div className="grid grid-cols-2 gap-x-5 gap-y-4 sm:grid-cols-3 lg:grid-cols-5">
                  <Metric
                    label="Total latency"
                    value={ms(row.latency_ms)}
                    detail={
                      failed
                        ? "failed before generation"
                        : measured
                          ? `TTFT ${ms(row.ttft_ms)} · gen ${ms(generation)}`
                          : "first-token timing not measured"
                    }
                  />
                  <Metric
                    label="Time to first token"
                    value={measured ? ms(row.ttft_ms) : "—"}
                    detail={
                      failed
                        ? "no first token"
                        : measured
                          ? `generation takes ${ms(generation)}`
                          : "first-token timing not recorded"
                    }
                  />
                  <Metric
                    label="Generation rate"
                    value={
                      measured
                        ? tokensPerSecondLabel(row.output_tokens, generation) ?? "—"
                        : "—"
                    }
                    detail={`${row.output_tokens.toLocaleString()} output tokens`}
                  />
                  <Metric
                    label="Billed cost"
                    value={usd(row.cost_micros, { dash: true })}
                    detail={`${providerName ?? row.provider} · key ${keyName}`}
                  />
                  <Metric
                    label="Cache"
                    value={`${row.cache_read_tokens.toLocaleString()} read`}
                    detail={`${row.cache_write_tokens.toLocaleString()} written`}
                  />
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
            </Tile>

            <Tile title="Raw payloads" span="col-span-12">
              <div className="flex flex-col gap-3">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div
                    role="tablist"
                    aria-label="Request trace"
                    className="inline-flex flex-wrap items-center gap-1 rounded-full bg-surface-3 p-1 text-small font-medium max-sm:w-full max-sm:flex-nowrap max-sm:overflow-x-auto max-sm:rounded-xl"
                  >
                    {TRACE_TABS.map((entry) => (
                      <button
                        key={entry.id}
                        type="button"
                        role="tab"
                        aria-selected={tab === entry.id}
                        onClick={() => setTab(entry.id)}
                        className={cx(
                          "rounded-full px-3 max-sm:shrink-0 max-sm:whitespace-nowrap max-sm:px-3.5 py-1 max-sm:min-h-11 transition-colors",
                          tab === entry.id
                            ? "bg-surface font-semibold text-fg"
                            : "text-muted hover:text-fg",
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
                  <dl className="grid grid-cols-1 gap-x-5 gap-y-3 text-small sm:grid-cols-2 lg:grid-cols-3">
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
                      <div key={label} className="flex min-w-0 flex-col gap-0.5">
                        <dt className="text-small text-muted">{label}</dt>
                        <dd className="break-all font-mono text-small font-semibold text-fg">
                          {value}
                        </dd>
                      </div>
                    ))}
                  </dl>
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
            </Tile>
          </TileGrid>
        </div>
      </div>
    </div>
  );
}

function Metric({
  label,
  value,
  detail,
}: {
  label: string;
  value: string;
  detail: string;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <span className="text-small text-muted">{label}</span>
      <span className="break-all font-mono text-title font-bold tabular-nums text-fg">{value}</span>
      <span className="break-words text-small tabular-nums text-muted">{detail}</span>
    </div>
  );
}

function Field({
  label,
  value,
  mono,
  wrap,
  title,
}: {
  label: string;
  value: string;
  mono?: boolean;
  wrap?: boolean;
  title?: string;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <span className="text-small text-muted">{label}</span>
      <span
        className={cx(
          "text-body font-semibold text-fg",
          mono && "font-mono tabular-nums",
          wrap ? "break-all" : "truncate",
        )}
        title={title ?? value}
      >
        {value}
      </span>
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
        "inline-flex max-sm:min-h-11 items-center gap-1.5 rounded-full bg-surface-3 px-2.5 py-1.5 text-small font-semibold text-fg transition-colors hover:bg-surface disabled:cursor-not-allowed disabled:opacity-50",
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
    <div className="rounded-xl bg-surface-3 px-4 py-4">
      <p className="text-body font-semibold text-fg">{title}</p>
      <p className="mt-1 max-w-[62ch] text-small leading-relaxed text-muted">{body}</p>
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
        <h3 className="text-body font-bold text-fg">Attempts</h3>
        {attempts.length > 1 ? (
          <span className="font-mono text-small text-muted">
            {attempts.length} in dispatch order
          </span>
        ) : null}
      </div>
      {isError ? (
        <ErrorNote error={error} onRetry={onRetry} />
      ) : isPending ? (
        <div aria-hidden className="h-14 animate-pulse rounded-xl bg-surface-3" />
      ) : attempts.length === 0 ? (
        <p className="rounded-xl bg-surface-3 px-3 py-2 text-small text-muted">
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
                className="flex flex-col gap-1.5 rounded-xl bg-surface-3 px-3 py-2"
              >
                <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-small">
                  <span className="font-mono tabular-nums text-muted">#{attempt.attempt}</span>
                  <span className="min-w-0 flex-1 truncate font-mono text-fg">
                    <span className="text-muted">{provider ?? attempt.provider}/</span>
                    {id}
                  </span>
                  <span
                    className={cx(
                      "rounded-full px-1.5 py-0.5 text-small font-semibold tabular-nums",
                      attemptFailed
                        ? "bg-neg-tint text-neg-ink"
                        : "bg-pos-tint text-pos-ink",
                    )}
                    title={
                      attempt.status === 0
                        ? "no response: transport failure or open breaker"
                        : statusText(attempt.status)
                    }
                  >
                    {attempt.status || "err"}
                  </span>
                  <span className="font-mono tabular-nums text-muted">
                    {ms(attempt.latency_ms)}
                  </span>
                  {served ? <span className="text-small text-muted">served</span> : null}
                </div>
                {maxLatency > 0 ? (
                  <div aria-hidden className="h-1 overflow-hidden rounded-full bg-surface">
                    <div
                      className={cx(
                        "h-full rounded-full",
                        attemptFailed ? "bg-neg-fill" : "bg-pos-fill",
                      )}
                      style={{ width: `${barPct}%` }}
                    />
                  </div>
                ) : null}
                {attemptFailed && attempt.error ? (
                  <p className="break-words text-small leading-relaxed text-neg-ink">
                    {attempt.error}
                  </p>
                ) : null}
                {attemptFailed && nextAttempt ? (
                  <p className="font-mono text-small text-muted">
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
      <p className="max-w-[70ch] text-small leading-relaxed text-muted">
        Sends the captured request again through this gateway against another model. The replay is
        recorded as its own request, tagged{" "}
        <span className="font-mono text-fg">replay_of={requestId.slice(0, 8)}</span>.
      </p>
      <div className="flex flex-wrap items-end gap-2">
        <label className="block min-w-[12rem] flex-1">
          <span className="mb-1 block text-small text-muted">Target model</span>
          <ModelSelect
            value={model}
            onChange={setModel}
            ariaLabel="Replay target model"
            allowEmpty="Pick a model to replay against"
            className="max-sm:h-11"
          />
        </label>
        <button
          type="button"
          disabled={!model || replay.isPending}
          onClick={() => {
            if (model) replay.mutate(model);
          }}
          className="inline-flex max-sm:min-h-11 items-center gap-1.5 rounded-full bg-accent px-3.5 py-1.5 text-small font-semibold text-accent-ink transition-colors hover:bg-accent-hover disabled:cursor-not-allowed disabled:opacity-50"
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
          <div className="flex flex-wrap items-center gap-2 text-small text-muted">
            <span
              className={cx(
                "rounded-full px-1.5 py-0.5 font-mono text-small font-semibold",
                result.status >= 400
                  ? "bg-neg-tint text-neg-ink"
                  : "bg-pos-tint text-pos-ink",
              )}
            >
              {result.status}
            </span>
            <span className="font-mono text-fg">{result.model}</span>
            {result.original_model && result.original_model !== result.model ? (
              <span>
                was <span className="font-mono">{result.original_model}</span>
              </span>
            ) : null}
            {result.request_id ? (
              <>
                <span
                  title={result.request_id}
                  className="max-w-[14rem] truncate rounded-full bg-surface-3 px-2 py-0.5 font-mono text-small"
                >
                  new request {result.request_id.slice(0, 8)}
                </span>
                <Link
                  to="/activity"
                  title="Replays are newest first in the request log"
                  className="inline-flex items-center gap-1 rounded-full bg-surface-3 px-2 py-0.5 text-small text-muted transition-colors hover:text-fg"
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
    <div className="flex min-w-0 flex-col overflow-hidden rounded-xl bg-surface-3">
      <div className="flex items-center justify-between gap-2 px-3 pb-1 pt-2">
        <span className="min-w-0 truncate text-small font-semibold text-fg">{label}</span>
      </div>
      {text ? (
        <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words px-3 pb-2 font-mono text-small leading-relaxed text-muted">
          {text}
        </pre>
      ) : (
        <p className="px-3 pb-2 text-small text-muted">(no body)</p>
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
      <div className="rounded-xl bg-surface-3 px-4 py-6 text-small leading-relaxed text-muted">
        This request has no usable first-token timing, so the connect, model and generation phases
        cannot be separated. Failed and unrouted requests stop before generation begins.
      </div>
    );
  }

  const segments = phased
    ? [
        { label: "connect + headers", value: upstreamMs, color: "bg-accent" },
        { label: "model → first token", value: waitMs, color: "bg-fg" },
        { label: "generation", value: generation, color: "bg-pos-fill" },
      ]
    : [
        { label: "first output", value: ttftMs, color: "bg-accent" },
        { label: "generation", value: generation, color: "bg-pos-fill" },
      ];

  return (
    <div className="flex flex-col gap-4">
      <div aria-hidden className="flex h-3 w-full gap-0.5 overflow-hidden rounded-full bg-surface-3">
        {segments.map((segment) => (
          <div
            key={segment.label}
            className={cx("h-full", segment.color)}
            style={{ width: `${Math.max(0, (segment.value / latencyMs) * 100)}%` }}
            title={`${segment.label}: ${ms(segment.value)}`}
          />
        ))}
      </div>

      <div className="flex flex-col gap-2 text-small">
        {segments.map((segment) => {
          const share = latencyMs > 0 ? (segment.value / latencyMs) * 100 : 0;
          const segmentRate =
            segment.label === "generation"
              ? tokensPerSecondLabel(outputTokens, segment.value)
              : null;
          return (
            <div
              key={segment.label}
              className="flex flex-wrap items-center justify-between gap-2"
            >
              <div className="flex min-w-0 items-center gap-2.5">
                <span aria-hidden className={cx("h-2.5 w-2.5 shrink-0 rounded-full", segment.color)} />
                <span className="font-medium text-fg">{segment.label}</span>
              </div>
              <div className="flex flex-wrap items-center gap-3 font-mono tabular-nums">
                <span className="text-muted">
                  {share.toFixed(1)}%{segmentRate ? ` · ${segmentRate}` : ""}
                </span>
                <span
                  className={cx(
                    "font-semibold",
                    segment.label === "generation" ? "text-pos-ink" : "text-fg",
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
