import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowRight, ArrowsClockwise, Copy } from "@phosphor-icons/react";
import { useMutation } from "@tanstack/react-query";
import { Tile } from "../molecules/Tile";
import { ModelSelect } from "../model-select";
import { ErrorNote, cx } from "../ui";
import { useCapture, useCaptureText } from "../capture-viewer";
import { RequestPayloadPanel, ResponsePayloadPanel, resolveDialect } from "../payload-inspector";
import { replayBodyText, replayRequest, type RequestAttempt, type UsageEvent } from "../../lib/api";
import { parsePayload, parseResponse } from "../../lib/payload-model";
import { CopyAction } from "./copy-action";
import { attemptLine, didFail, errorText, isMeasured, timeText } from "./panel-model";

const TABS = [
  { id: "request", label: "Request" },
  { id: "response", label: "Response" },
  { id: "details", label: "Details" },
  { id: "replay", label: "Replay" },
] as const;

type Tab = (typeof TABS)[number]["id"];

export type DetailFacts = {
  endpoint: string;
  providerName: string;
  keyName: string | null;
  requestedRef: string;
  routedTo: string;
  resolvedRef: string;
  sameAs: string | null;
  contextWindow: number | null;
};

export function Payloads({
  row,
  facts,
  attempts,
}: {
  row: UsageEvent;
  facts: DetailFacts;
  attempts: RequestAttempt[];
}) {
  const [tab, setTab] = useState<Tab>("request");
  const requestText = useCaptureText(row.request_id || null, "request");
  const responseText = useCaptureText(row.request_id || null, "response");
  const copyValue =
    tab === "request"
      ? requestText
      : tab === "response"
        ? responseText
        : JSON.stringify(summaryOf(row, facts, attempts), null, 2);

  return (
    <Tile title="What was sent and what came back" span="col-span-12">
      <div className="flex flex-col gap-4">
        <div className="flex flex-wrap items-center gap-1">
          <div role="tablist" aria-label="Request trace" className="flex shrink-0 flex-wrap items-center gap-1">
            {TABS.map((entry) => (
              <button
                key={entry.id}
                type="button"
                role="tab"
                aria-selected={tab === entry.id}
                onClick={() => setTab(entry.id)}
                className={cx(
                  "h-10 shrink-0 rounded-xl px-1.5 text-small transition-colors max-sm:h-11 min-[560px]:px-3 min-[560px]:text-body",
                  tab === entry.id
                    ? "bg-surface-3 font-semibold text-fg"
                    : "text-muted hover:text-fg",
                )}
              >
                {entry.label}
              </button>
            ))}
          </div>
          {tab === "replay" ? null : (
            <CopyAction
              value={copyValue}
              title="Copy as JSON"
              disabled={copyValue.length === 0}
              className="ml-auto shrink-0"
            >
              <span className="max-sm:hidden">Copy JSON</span>
              <Copy size={15} className="sm:hidden" />
            </CopyAction>
          )}
        </div>

        <div role="tabpanel" aria-label={TABS.find((entry) => entry.id === tab)?.label}>
          {tab === "request" ? (
            row.request_id ? (
              <RequestPayloadPanel
                requestId={row.request_id}
                endpoint={row.endpoint ?? "/v1/chat/completions"}
                contextWindow={facts.contextWindow}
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
              <ResponsePayloadPanel
                requestId={row.request_id}
                endpoint={row.endpoint ?? "/v1/chat/completions"}
              />
            ) : (
              <TraceCallout
                title="No captured response body"
                body="This event has no request id, so its wire payload cannot be looked up."
              />
            )
          ) : null}

          {tab === "details" ? <Details row={row} facts={facts} attempts={attempts} /> : null}

          {tab === "replay" ? (
            row.request_id ? (
              <ReplayPanel
                key={row.request_id}
                requestId={row.request_id}
                originalModel={facts.requestedRef}
              />
            ) : (
              <TraceCallout
                title="Replay needs a recorded request"
                body="Replays resend a captured request; this event has no request id to replay."
              />
            )
          ) : null}
        </div>
      </div>
    </Tile>
  );
}

function summaryOf(row: UsageEvent, facts: DetailFacts, attempts: RequestAttempt[]) {
  return {
    request_id: row.request_id || null,
    ts: row.ts,
    status: row.status,
    streamed: row.streamed,
    method: row.method,
    endpoint: facts.endpoint,
    protocol: row.protocol,
    provider: facts.providerName,
    requested_model: facts.requestedRef,
    routed_model: facts.routedTo || null,
    resolved_ref: facts.resolvedRef || null,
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
}

function Details({
  row,
  facts,
  attempts,
}: {
  row: UsageEvent;
  facts: DetailFacts;
  attempts: RequestAttempt[];
}) {
  const captured = useCapture(row.request_id || null);
  const dialect = resolveDialect(captured.data?.request_anatomy ?? null, facts.endpoint);
  const requestText = captured.data?.request_body ?? "";
  const responseText = captured.data?.response_body ?? "";
  const messages = useMemo(() => {
    const doc = parsePayload(requestText, {
      dialectHint: dialect,
      truncated: Boolean(captured.data?.request_truncated),
    });
    return doc.parsed && doc.turns.length > 0 ? doc.turns.length : null;
  }, [requestText, dialect, captured.data?.request_truncated]);
  const response = useMemo(
    () =>
      parseResponse(responseText, {
        dialectHint: dialect,
        truncated: Boolean(captured.data?.response_truncated),
      }),
    [responseText, dialect, captured.data?.response_truncated],
  );

  const failed = didFail(row);
  const measured = isMeasured(row);
  const finishReason = row.finish_reason ?? response.finish ?? null;
  const tools = response.blocks.flatMap((block) => (block.kind === "tool_call" ? [block.name] : []));
  const cache =
    row.cache_read_tokens > 0 || row.cache_write_tokens > 0
      ? `${row.cache_read_tokens.toLocaleString()} read · ${row.cache_write_tokens.toLocaleString()} written`
      : "";
  const reasoning =
    row.reasoning_tokens > 0
      ? `${row.reasoning_tokens.toLocaleString()} tokens${row.reasoning_effort ? ` · ${row.reasoning_effort}` : ""}`
      : (row.reasoning_effort ?? "");

  const fields = [
    { label: "Request id", value: row.request_id, mono: true },
    { label: "API key", value: facts.keyName ?? "" },
    { label: "Provider", value: facts.providerName },
    { label: "Connection", value: row.connection_id ?? "", mono: true },
    { label: "Session", value: row.session_id ?? "", mono: true },
    { label: "Endpoint", value: `${row.method} ${facts.endpoint}`, mono: true },
    { label: "Protocol", value: row.protocol ?? "", mono: true },
    { label: "Streamed", value: row.streamed ? "Streamed" : "Buffered" },
    {
      label: "Routed model",
      value: facts.routedTo !== facts.requestedRef ? facts.routedTo : "",
      mono: true,
    },
    {
      label: "Resolved ref",
      value: facts.resolvedRef && facts.resolvedRef !== facts.routedTo ? facts.resolvedRef : "",
      mono: true,
    },
    { label: "Same as", value: facts.sameAs ?? "", mono: true },
    { label: "Finish reason", value: finishReason ?? "", mono: true },
    { label: "Messages", value: messages === null ? "" : String(messages) },
    { label: "Tool calls", value: tools.join(", "), mono: true },
    { label: "Reasoning", value: reasoning },
    { label: "Cache", value: cache },
    { label: "Time to first token", value: measured || row.ttft_ms <= 0 ? "" : timeText(row.ttft_ms) },
    { label: "Upstream", value: measured || row.upstream_ms <= 0 ? "" : timeText(row.upstream_ms) },
    { label: "Latency", value: measured ? "" : timeText(row.latency_ms) },
    { label: "Failed", value: failed ? (row.error ?? `status ${row.status}`) : "" },
  ].filter((field) => field.value.trim() !== "");

  return (
    <dl className="grid grid-cols-1 gap-x-6 gap-y-4 sm:grid-cols-2">
      {fields.map((field) => (
        <div key={field.label} className="min-w-0">
          <dt className="text-small text-muted">{field.label}</dt>
          <dd
            className={cx(
              "text-body",
              field.mono ? "break-all font-mono" : "font-semibold [overflow-wrap:anywhere]",
            )}
          >
            {field.value}
          </dd>
        </div>
      ))}
      {attempts.length > 1 ? (
        <div className="min-w-0 sm:col-span-2">
          <dt className="text-small text-muted">Attempts</dt>
          <dd className="mt-1 flex flex-col gap-1">
            {attempts.map((attempt) => (
              <p key={attempt.attempt} className="break-all font-mono text-small text-muted">
                Try {attempt.attempt} · {attemptLine(attempt, 1)}
                {attempt.error ? ` · ${errorText(attempt.error)}` : ""}
              </p>
            ))}
          </dd>
        </div>
      ) : null}
    </dl>
  );
}

function TraceCallout({ title, body }: { title: string; body: string }) {
  return (
    <div className="rounded-xl bg-surface-3 px-4 py-4">
      <p className="text-body font-semibold">{title}</p>
      <p className="mt-1 max-w-[62ch] text-small leading-relaxed text-muted">{body}</p>
    </div>
  );
}

function ReplayPanel({ requestId, originalModel }: { requestId: string; originalModel: string }) {
  const [model, setModel] = useState("");
  const replay = useMutation({
    mutationFn: (target: string) => replayRequest(requestId, target),
  });
  const result = replay.data;
  return (
    <div className="flex flex-col gap-3">
      <p className="max-w-[70ch] text-body leading-relaxed text-muted">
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
          className="inline-flex h-10 items-center gap-1.5 rounded-xl bg-accent px-4 text-body font-semibold text-accent-ink transition-colors hover:bg-accent-hover disabled:cursor-not-allowed disabled:opacity-50 max-sm:h-11"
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
                "rounded-full px-2 py-0.5 font-mono text-small font-semibold",
                result.status >= 400 ? "bg-neg-tint text-neg-ink" : "bg-pos-tint text-pos-ink",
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
    <div className="flex min-w-0 flex-col overflow-hidden rounded-xl bg-surface-3">
      <div className="flex items-center justify-between gap-2 px-3 pb-1 pt-2">
        <span className="min-w-0 truncate text-small font-semibold">{label}</span>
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
