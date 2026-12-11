import { useEffect, useRef, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import {
  Badge,
  Button,
  CopyButton,
  CopyChip,
  Disclosure,
  ErrorNote,
  Modal,
  StatusPill,
  cx,
  statusText,
} from "./ui";
import { useMutation } from "@tanstack/react-query";
import { CaptureViewer } from "./capture-viewer";
import { ModelSelect } from "./model-select";
import { ms, splitRef, usd, when } from "../lib/format";
import {
  canonicalEventRef,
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
    />
  );
}

function RequestInspectorBody({
  row,
  onClose,
  baseUrl,
  keyNames,
  providerName,
  onPrev,
  onNext,
  positionLabel,
}: Omit<RequestInspectorDrawerProps, "open" | "row"> & { row: UsageEvent }) {
  const [opener] = useState<HTMLElement | null>(() =>
    typeof document !== "undefined" && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null,
  );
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
    if (!onPrev && !onNext) return;
    const onKeyDown = (event: KeyboardEvent) => {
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
      if (event.key === "ArrowDown" || event.key === "j") {
        if (onNext) {
          event.preventDefault();
          onNext();
        }
      } else if (event.key === "ArrowUp" || event.key === "k") {
        if (onPrev) {
          event.preventDefault();
          onPrev();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onPrev, onNext]);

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
  const failedAttempts = attempts.filter(
    (a) => a.status === 0 || a.status >= 400 || a.error !== null,
  );
  const showAttempts =
    row.request_id !== "" &&
    (detail.isPending || detail.isError || attempts.length > 1 || failedAttempts.length > 0);
  const maxAttemptLatency = attempts.reduce((max, a) => Math.max(max, a.latency_ms), 0);

  const requestedRef = requestedRefOf(row);
  const routedTo = routedTargetOf(row, registry.data);
  const resolvedRef = row.resolved_ref?.trim() || "";
  const route = (row.route ?? row.route_trail?.split("\n") ?? [])
    .map((step) => step.trim())
    .filter(Boolean);
  const sameAs = sameAsRef(row, registry.data);
  const modelRef = canonicalEventRef(row, registry.data) || requestedRef;
  const inspectConnectionId =
    row.connection_id ?? attempts.find((attempt) => attempt.connection_id)?.connection_id ?? null;
  const hasStepper = onPrev !== undefined || onNext !== undefined;
  const titleText = requestedRef;
  const descriptionText = row.request_id ? `request ${row.request_id.slice(0, 8)}` : "request";

  return (
    <Modal
      open
      variant="drawer"
      modal={false}
      width="md"
      title={titleText}
      description={descriptionText}
      onClose={onClose}
      footer={
        <div className="flex w-full flex-wrap items-center gap-2">
          {modelRef ? (
            <Link
              to={`/playground/chat?model=${encodeURIComponent(modelRef)}`}
              className="inline-flex h-8 items-center gap-1.5 rounded-full border border-[var(--color-line-strong)] bg-surface px-3 text-body font-medium text-fg transition-colors hover:bg-surface-3"
            >
              Replay in Playground →
            </Link>
          ) : null}
          {inspectConnectionId ? (
            <Link
              to={`/providers?inspect=${encodeURIComponent(inspectConnectionId)}`}
              className="inline-flex h-8 items-center gap-1.5 rounded-full border border-line bg-surface px-3 text-body text-muted transition-colors hover:border-[var(--color-line-strong)] hover:bg-surface-3 hover:text-fg"
            >
              Inspect provider →
            </Link>
          ) : null}
          {row.request_id ? <CopyChip value={row.request_id} label="request ID" /> : null}
          <CopyButton
            value={curlFor(baseUrl, endpoint, modelRef || row.model)}
            label="Copy as cURL"
            className="ml-auto"
          />
        </div>
      }
    >
      <div className="-mx-5 -mt-5 mb-4 flex flex-wrap items-center justify-between gap-2 border-b border-line bg-surface-2 px-5 py-2.5 min-[560px]:-mx-6 min-[560px]:px-6">
        <div className="flex min-w-0 items-center gap-2 tnum">
          <StatusPill status={row.status} title={row.error ?? undefined} />
          {row.streamed ? <Badge tone="neutral">streamed</Badge> : null}
        </div>
        {hasStepper ? (
          <div className="flex shrink-0 items-center gap-1.5">
            {positionLabel ? (
              <span className="px-1 font-mono text-caption text-faint tnum">{positionLabel}</span>
            ) : null}
            <Button
              size="sm"
              variant="quiet"
              onClick={() => onPrev?.()}
              disabled={!onPrev}
              ariaLabel="Previous request (ArrowUp or k)"
              title="Previous request (k / ↑)"
            >
              ‹ Prev
            </Button>
            <Button
              size="sm"
              variant="quiet"
              onClick={() => onNext?.()}
              disabled={!onNext}
              ariaLabel="Next request (ArrowDown or j)"
              title="Next request (j / ↓)"
            >
              Next ›
            </Button>
          </div>
        ) : null}
      </div>

      <div className="space-y-4">
        {failed ? (
          <div
            role="alert"
            className="rounded-[var(--radius-surface)] border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-3 py-2 text-small text-[var(--color-neg-ink)]"
          >
            {row.error ?? `upstream answered ${row.status} ${statusText(row.status)}`}
          </div>
        ) : null}

        <div className="grid grid-cols-2 gap-2.5 xl:grid-cols-4">
          <TelemetryTile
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
          <TelemetryTile
            label="Tokens (in → out)"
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
          <TelemetryTile
            label="Finish reason"
            value={row.finish_reason ?? "—"}
            detail={failed ? statusText(row.status) : row.streamed ? "streamed cleanly" : "buffered"}
            tone={failed ? "neg" : "pos"}
          />
          <TelemetryTile
            label="Billed cost"
            value={usd(row.cost_micros, { dash: true })}
            detail={`${providerName ?? row.provider} · key ${(row.key_id ? keyNames?.get(row.key_id) : undefined) ?? "—"}`}
          />
        </div>

        {failed ? null : (
          <LatencyBreakdown
            latencyMs={row.latency_ms}
            ttftMs={row.ttft_ms}
            upstreamMs={row.upstream_ms}
            streamed={row.streamed}
            measured={measured}
            phased={phased}
            waitMs={waitMs}
            generation={generation}
            outputTokens={row.output_tokens}
          />
        )}

        <section
          aria-label="Request context"
          className="overflow-hidden rounded-[var(--radius-surface)] border border-line bg-surface"
        >
          <div className="border-b border-line px-3.5 py-2">
            <h3 className="text-small font-semibold text-fg">Request context</h3>
          </div>
          <div className="grid grid-cols-1 gap-2 p-3 min-[420px]:grid-cols-2">
            <ContextField label="When" value={when(row.ts)} />
            <ContextField label="Provider" value={providerName ?? row.provider} />
            <ContextField
              label="API key"
              value={(row.key_id ? keyNames?.get(row.key_id) : undefined) ?? "—"}
            />
            <ContextField
              label="Model"
              value={requestedRef}
              note={sameAs ? `same as ${sameAs}` : undefined}
              mono
            />
            <ContextField
              label="Routed to"
              value={routedTo || "—"}
              note={
                resolvedRef && resolvedRef !== routedTo ? `dispatched as ${resolvedRef}` : undefined
              }
              mono
            />
            {row.endpoint ? (
              <ContextField
                label="Endpoint"
                value={`${row.method} ${row.endpoint}`}
                mono
                span
              />
            ) : null}
            {row.protocol ? <ContextField label="Protocol" value={row.protocol} mono /> : null}
            <ContextField
              label="Cache"
              value={
                failed
                  ? "—"
                  : `${row.cache_read_tokens.toLocaleString()} read · ${row.cache_write_tokens.toLocaleString()} write`
              }
              mono
            />
            <ContextField label="Connection" value={row.connection_id ?? "—"} mono />
            {row.session_id ? <ContextField label="Session" value={row.session_id} mono /> : null}
            {route.length > 0 ? (
              <div className="rounded-[var(--radius-control)] border border-line bg-surface-2 px-2.5 py-2 min-[420px]:col-span-2">
                <span className="text-caption font-medium uppercase tracking-wider text-faint">
                  Resolved through
                </span>
                <div className="mt-1 flex flex-wrap gap-1">
                  {route.map((step) => (
                    <span
                      key={step}
                      className="break-words rounded-[var(--radius-xs)] border border-line bg-surface px-1.5 py-0.5 font-mono text-caption text-muted"
                    >
                      {step}
                    </span>
                  ))}
                </div>
              </div>
            ) : null}
          </div>
        </section>

        {showAttempts ? (
          <section aria-label="attempts" className="space-y-2">
            <div className="flex items-baseline justify-between gap-2">
              <h3 className="text-small font-medium text-muted">Attempts</h3>
              {attempts.length > 1 ? (
                <span className="text-caption text-faint tnum">
                  {attempts.length} in dispatch order
                </span>
              ) : null}
            </div>
            {detail.isError ? (
              <ErrorNote error={detail.error} onRetry={() => void detail.refetch()} />
            ) : detail.isPending ? (
              <div aria-hidden className="rounded-[var(--radius-surface)] border border-line px-3 py-2.5">
                <div className="h-3 w-2/3 rounded bg-surface-2" />
              </div>
            ) : (
              <ol className="divide-y divide-[var(--color-rule)] rounded-[var(--radius-surface)] border border-line">
                {attempts.map((attempt, index) => {
                  const attemptFailed =
                    attempt.status === 0 || attempt.status >= 400 || attempt.error !== null;
                  const { provider, id } = splitRef(attempt.model);
                  const served = !attemptFailed && index === attempts.length - 1;
                  const nextAttempt = attempts[index + 1];
                  const barPct =
                    maxAttemptLatency > 0
                      ? Math.max(4, Math.min(100, (attempt.latency_ms / maxAttemptLatency) * 100))
                      : 0;
                  return (
                    <li key={attempt.attempt} className="space-y-1.5 px-3 py-2">
                      <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-small">
                        <span className="font-mono text-faint tnum">#{attempt.attempt}</span>
                        <span className="min-w-0 flex-1 truncate font-mono">
                          <span className="text-faint">{provider ?? attempt.provider}/</span>
                          {id}
                        </span>
                        <span aria-hidden className="text-faint">
                          ·
                        </span>
                        <Badge
                          tone={attemptFailed ? "neg" : "pos"}
                          title={
                            attempt.status === 0
                              ? "no response: transport failure or open breaker"
                              : statusText(attempt.status)
                          }
                        >
                          <span className="font-mono tnum">{attempt.status || "err"}</span>
                        </Badge>
                        <span aria-hidden className="text-faint">
                          ·
                        </span>
                        <span className="font-mono text-muted tnum">{ms(attempt.latency_ms)}</span>
                        {served ? <span className="text-caption text-faint">served</span> : null}
                      </div>
                      {maxAttemptLatency > 0 ? (
                        <div
                          aria-hidden
                          className="h-1 overflow-hidden rounded-full bg-[var(--color-rule)]"
                        >
                          <div
                            className={cx(
                              "h-full rounded-full",
                              attemptFailed ? "bg-[var(--color-neg-fill)]" : "bg-[var(--color-pos-fill)]",
                            )}
                            style={{ width: `${barPct}%` }}
                          />
                        </div>
                      ) : null}
                      {attemptFailed && attempt.error ? (
                        <p className="break-words text-small leading-[1.45] text-neg">
                          {attempt.error}
                        </p>
                      ) : null}
                      {attemptFailed && nextAttempt ? (
                        <p className="text-caption text-faint">
                          fell back to {attemptTargetName(nextAttempt)}
                        </p>
                      ) : null}
                    </li>
                  );
                })}
              </ol>
            )}
          </section>
        ) : null}

        {row.request_id ? (
          <Disclosure key={row.request_id} title="Captured bodies · request + response">
            <CaptureViewer requestId={row.request_id} />
          </Disclosure>
        ) : null}

        {row.request_id ? (
          <Disclosure key={`replay-${row.request_id}`} title="Replay against…">
            <ReplayPanel
              requestId={row.request_id}
              originalModel={requestedRef || row.model}
            />
          </Disclosure>
        ) : null}
      </div>
    </Modal>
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
    <div className="space-y-3">
      <p className="text-caption leading-relaxed text-faint">
        Sends the captured request again through this gateway against another model. The replay is
        recorded as its own request, tagged{" "}
        <span className="font-mono">replay_of={requestId.slice(0, 8)}</span>.
      </p>
      <div className="flex flex-wrap items-end gap-2">
        <label className="block min-w-[12rem] flex-1">
          <span className="mb-1 block text-caption font-medium uppercase tracking-wider text-faint">
            Target model
          </span>
          <ModelSelect
            value={model}
            onChange={setModel}
            ariaLabel="Replay target model"
            allowEmpty="Pick a model to replay against"
          />
        </label>
        <Button
          size="sm"
          variant="primary"
          disabled={!model}
          loading={replay.isPending}
          pendingLabel="Replaying…"
          onClick={() => {
            if (model) replay.mutate(model);
          }}
        >
          Replay
        </Button>
      </div>
      {replay.isError ? (
        <ErrorNote
          error={replay.error}
          title="Replay failed"
          onRetry={model ? () => replay.mutate(model) : undefined}
        />
      ) : null}
      {result ? (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center gap-2 text-caption text-faint">
            <Badge tone={result.status >= 400 ? "neg" : "pos"}>{result.status}</Badge>
            <span className="font-mono text-muted">{result.model}</span>
            {result.original_model && result.original_model !== result.model ? (
              <span>
                was <span className="font-mono">{result.original_model}</span>
              </span>
            ) : null}
            {result.request_id ? (
              <>
                <CopyChip value={result.request_id} label="new request ID" />
                <Link
                  to="/activity"
                  title="Replays are newest first in the request log"
                  className="inline-flex h-6 items-center rounded-full border border-line px-2 text-caption text-muted transition-colors hover:border-[var(--color-line-strong)] hover:text-fg"
                >
                  Open in request log →
                </Link>
              </>
            ) : null}
          </div>
          <div className="grid gap-2 min-[720px]:grid-cols-2">
            <ReplayBody
              label={`Original · ${result.original_model ?? originalModel}`}
              text={replayBodyText(result.original_response)}
            />
            <ReplayBody
              label={`Replay · ${result.model}`}
              text={replayBodyText(result.response)}
            />
          </div>
        </div>
      ) : null}
    </div>
  );
}

function ReplayBody({ label, text }: { label: string; text: string }) {
  return (
    <div className="min-w-0 overflow-hidden rounded-[var(--radius-surface)] border border-line">
      <div className="flex items-center justify-between gap-2 border-b border-rule bg-surface-2 px-3 py-1.5">
        <span className="min-w-0 truncate text-caption font-medium text-fg">{label}</span>
        {text ? <CopyButton value={text} label="Copy" /> : null}
      </div>
      {text ? (
        <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words px-3 py-2 font-mono text-caption leading-relaxed text-muted">
          {text}
        </pre>
      ) : (
        <p className="px-3 py-2 text-small text-faint">(no body)</p>
      )}
    </div>
  );
}

function LatencyBreakdown({
  latencyMs,
  ttftMs,
  upstreamMs,
  streamed,
  measured,
  phased,
  waitMs,
  generation,
  outputTokens,
}: {
  latencyMs: number;
  ttftMs: number;
  upstreamMs: number;
  streamed: boolean;
  measured: boolean;
  phased: boolean;
  waitMs: number;
  generation: number;
  outputTokens: number;
}): ReactNode {
  const rate = streamed && phased ? tokensPerSecondLabel(outputTokens, generation) : null;
  return (
    <div className="space-y-2">
      <div className="text-body text-muted">
        Latency <span className="font-mono text-fg tnum">{ms(latencyMs)}</span>
        {streamed ? <span className="text-faint"> · streamed</span> : null}
      </div>
      {measured ? (
        phased ? (
          <div>
            <div className="text-small text-faint">
              First output <span className="font-mono tnum">{ms(ttftMs)}</span> · generation{" "}
              <span className="font-mono tnum">{ms(generation)}</span>
              {rate ? <span className="font-mono tnum"> · {rate}</span> : null}
            </div>
            <div
              aria-hidden
              className="mt-2 flex h-2 overflow-hidden rounded-full bg-[var(--color-rule)]"
              title="connect and headers, model wait, generation"
            >
              <span
                className="bg-[var(--color-series-3)]"
                style={{ width: `${(upstreamMs / latencyMs) * 100}%` }}
              />
              <span className="bg-accent" style={{ width: `${(waitMs / latencyMs) * 100}%` }} />
              <span
                className="bg-[var(--color-pos)]"
                style={{ width: `${(generation / latencyMs) * 100}%` }}
              />
            </div>
            <dl className="mt-2 grid grid-cols-[auto_1fr_auto] items-center gap-x-2 gap-y-1 text-caption">
              {[
                ["connect + headers", upstreamMs, "var(--color-series-3)"],
                ["model → first token", waitMs, "var(--color-accent)"],
                ["generation", generation, "var(--color-pos)"],
              ].map(([label, value, color]) => (
                <div key={String(label)} className="contents">
                  <span
                    aria-hidden
                    className="h-2 w-2 rounded-full"
                    style={{ backgroundColor: String(color) }}
                  />
                  <span className="text-muted">{label}</span>
                  <span className="text-right font-mono text-fg tnum">{ms(Number(value))}</span>
                </div>
              ))}
            </dl>
          </div>
        ) : (
          <div>
            <div className="text-small text-faint">
              First output <span className="font-mono tnum">{ms(ttftMs)}</span> · generation{" "}
              <span className="font-mono tnum">{ms(generation)}</span>
            </div>
            <div
              className="mt-1.5 flex h-1.5 overflow-hidden rounded-full bg-[var(--color-rule)]"
              title="time to first output vs generation"
            >
              <span
                aria-hidden
                className="bg-accent"
                style={{ width: `${(ttftMs / latencyMs) * 100}%` }}
              />
            </div>
          </div>
        )
      ) : null}
    </div>
  );
}

const TELEMETRY_TONE: Record<"default" | "accent" | "pos" | "neg", string> = {
  default: "text-fg",
  accent: "text-accent-text",
  pos: "text-[var(--color-pos)]",
  neg: "text-[var(--color-neg)]",
};

function TelemetryTile({
  label,
  value,
  detail,
  tone = "default",
}: {
  label: string;
  value: string;
  detail: string;
  tone?: keyof typeof TELEMETRY_TONE;
}) {
  return (
    <div className="flex flex-col justify-between gap-1.5 rounded-[var(--radius-surface)] border border-line bg-surface-2 px-3 py-2.5">
      <span className="text-caption font-medium uppercase tracking-wider text-faint">{label}</span>
      <span
        className={cx(
          "truncate font-mono text-lead font-semibold tnum",
          TELEMETRY_TONE[tone],
        )}
      >
        {value}
      </span>
      <span className="truncate font-mono text-caption text-muted tnum" title={detail}>
        {detail}
      </span>
    </div>
  );
}

function ContextField({
  label,
  value,
  note,
  mono,
  span,
}: {
  label: string;
  value: string;
  note?: string;
  mono?: boolean;
  span?: boolean;
}) {
  return (
    <div
      className={cx(
        "min-w-0 rounded-[var(--radius-control)] border border-line bg-surface-2 px-2.5 py-2",
        span && "min-[420px]:col-span-2",
      )}
    >
      <div className="text-caption font-medium uppercase tracking-wider text-faint">{label}</div>
      <div
        className={cx(
          "mt-0.5 truncate text-small text-fg",
          mono ? "font-mono tnum" : "tnum",
        )}
        title={value}
      >
        {value}
      </div>
      {note ? <div className="mt-0.5 truncate font-mono text-caption text-faint">{note}</div> : null}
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
