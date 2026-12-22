import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { Code, Trash } from "@phosphor-icons/react";
import { Button, ErrorNote, Segmented, Toggle, useCopy } from "../components/ui";
import { Heading } from "../components/atoms";
import { EffortPicker } from "../components/effort-picker";
import { ModelSelect } from "../components/model-select";
import { findModelRef } from "../lib/model-ref";
import { useModels, usePlaygroundKey, useSystem, useTemplates } from "../lib/queries";
import { Composer } from "./playground/composer";
import {
  DIALECTS,
  ENDPOINTS,
  MAX_OUTPUT_TOKENS,
  buildWireRequest,
  describeTemperature,
  parseTemperature,
  type Dialect,
} from "./playground/request";
import {
  EmptyPlayground,
  TurnCard,
  chatDelta,
  createTurn,
  httpErrorMessage,
  mergeToolCalls,
  messagesDelta,
  parseSseFrame,
  type ToolCallDelta,
  type Turn,
} from "./playground/turn-card";


const NO_LEVELS: string[] = [];

export default function Playground() {
  const models = useModels();
  const system = useSystem();
  const templates = useTemplates();
  const key = usePlaygroundKey();

  const [searchParams, setSearchParams] = useSearchParams();
  const modelParam = searchParams.get("model");
  const templateParam = searchParams.get("template");
  const promptParam = searchParams.get("prompt");

  const [dialect, setDialect] = useState<Dialect>("chat");
  const [model, setModel] = useState(() => searchParams.get("model")?.trim() ?? "");
  const [systemPrompt, setSystemPrompt] = useState("");
  const [activeTemplateId, setActiveTemplateId] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [temp, setTemp] = useState("1");
  const [temperatureOn, setTemperatureOn] = useState(false);
  const [maxTokens, setMaxTokens] = useState(MAX_OUTPUT_TOKENS);
  const [topP, setTopP] = useState("1");
  const [topPOn, setTopPOn] = useState(false);
  const [stream, setStream] = useState(true);
  const [effort, setEffort] = useState("");
  const [draft, setDraft] = useState("");
  const [turns, setTurns] = useState<Turn[]>([]);
  const [scrolledUp, setScrolledUp] = useState(false);
  const [copiedCurl, copyCurl] = useCopy();

  const nextId = useRef(0);
  const abortRef = useRef<AbortController | null>(null);
  const streamRafRef = useRef<number | null>(null);
  const transcriptRef = useRef<HTMLDivElement | null>(null);
  const pinnedToBottomRef = useRef(true);
  const effortFor = useRef<string | null>(null);

  const apiKey = key.data?.key ?? "";
  const streaming = turns.some((turn) => turn.status === "streaming");
  const needsKey = system.data?.require_api_key === true;
  const keyMissing = needsKey && apiKey.trim() === "";

  useEffect(() => {
    if (!modelParam || models.isLoading) return;
    const trimmed = modelParam.trim();
    if (trimmed) {
      const match = findModelRef(models.data, trimmed);
      setModel(match ? match.ref : trimmed);
    }
    const next = new URLSearchParams(searchParams);
    next.delete("model");
    setSearchParams(next, { replace: true });
  }, [modelParam, models.isLoading, models.data, searchParams, setSearchParams]);

  useEffect(() => {
    if (model !== "" || modelParam || !models.data?.length) return;
    const usable = models.data.filter((m) => m.enabled && m.available);
    const pick = usable.find((m) => m.source === "upstream") ?? usable[0] ?? models.data[0];
    if (pick) setModel(pick.ref);
  }, [model, modelParam, models.data]);

  useEffect(() => {
    if (!templateParam || !templates.data) return;
    const row = templates.data.find((template) => template.id === templateParam);
    if (row) {
      setSystemPrompt(row.body);
      setActiveTemplateId(row.id);
      setSettingsOpen(true);
    }
    const next = new URLSearchParams(searchParams);
    next.delete("template");
    setSearchParams(next, { replace: true });
  }, [templateParam, templates.data, searchParams, setSearchParams]);

  useEffect(() => {
    if (!promptParam) return;
    setSystemPrompt(promptParam);
    setSettingsOpen(true);
    const next = new URLSearchParams(searchParams);
    next.delete("prompt");
    setSearchParams(next, { replace: true });
  }, [promptParam, searchParams, setSearchParams]);

  const selected = models.data?.find((entry) => entry.ref === model);
  const levels = selected?.reasoning?.supported_efforts ?? NO_LEVELS;
  const mandatory = selected?.reasoning?.mandatory ?? false;
  const tempInfo = describeTemperature(selected, dialect, effort !== "" && effort !== "none");

  useEffect(() => {
    const support = selected?.reasoning;
    if (!support || levels.length === 0) {
      effortFor.current = model;
      setEffort("");
      return;
    }
    const initial =
      support.default_enabled === false ? "none" : (support.default_effort ?? levels[0] ?? "");
    if (effortFor.current !== model) {
      effortFor.current = model;
      setEffort(initial);
      return;
    }
    setEffort((current) => {
      if (current === "none" && !support.mandatory) return current;
      if (current !== "" && levels.includes(current)) return current;
      return initial;
    });
  }, [levels, model, selected]);

  useEffect(() => {
    if (Number.parseFloat(temp) > tempInfo.max) setTemp(String(tempInfo.max));
  }, [temp, tempInfo.max]);

  useEffect(() => {
    if (!streaming) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") abortRef.current?.abort();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [streaming]);

  useEffect(
    () => () => {
      abortRef.current?.abort();
      if (streamRafRef.current !== null) {
        window.cancelAnimationFrame(streamRafRef.current);
        streamRafRef.current = null;
      }
    },
    [],
  );

  useEffect(() => {
    const el = transcriptRef.current;
    if (!el || !pinnedToBottomRef.current) return;
    el.scrollTop = el.scrollHeight;
  }, [turns]);

  const handleTranscriptScroll = () => {
    const el = transcriptRef.current;
    if (!el) return;
    const isNearBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= 48;
    pinnedToBottomRef.current = isNearBottom;
    setScrolledUp(!isNearBottom);
  };

  const jumpToBottom = () => {
    const el = transcriptRef.current;
    if (!el) return;
    pinnedToBottomRef.current = true;
    setScrolledUp(false);
    el.scrollTop = el.scrollHeight;
  };

  const send = () => {
    const text = draft.trim();
    if (!text || model === "" || streaming) return;
    if (needsKey && apiKey.trim() === "") return;

    const controller = new AbortController();
    abortRef.current = controller;

    const userId = nextId.current++;
    const assistantId = nextId.current++;
    const startedAt = performance.now();
    const endpoint = ENDPOINTS[dialect];
    const { wire, headers } = buildWireRequest({
      dialect,
      model,
      text,
      turns,
      systemText: systemPrompt.trim(),
      temperature:
        temperatureOn && tempInfo.supported ? parseTemperature(temp, tempInfo.max) : undefined,
      effort,
      authKey: apiKey.trim(),
      maxTokens,
      topP: topPOn && tempInfo.supported ? Number.parseFloat(topP) : undefined,
      stream,
    });

    pinnedToBottomRef.current = true;
    setScrolledUp(false);
    setTurns((prev) => [
      ...prev,
      createTurn({ id: userId, role: "user", model: null, text, status: "done" }),
      createTurn({ id: assistantId, role: "assistant", model, text: "", status: "streaming" }),
    ]);
    setDraft("");

    let ttft: number | null = null;
    let raw = "";
    let pendingText = "";
    let pendingReasoning = "";
    let pendingTools: ToolCallDelta[] = [];
    let promptTokens: number | null = null;
    let completionTokens: number | null = null;
    let requestId: string | null = null;
    let httpStatus: number | null = null;
    let reader: ReadableStreamDefaultReader<Uint8Array> | null = null;
    const toolIndexByBlock = new Map<number, number>();

    const cancelScheduledFlush = () => {
      if (streamRafRef.current !== null) {
        window.cancelAnimationFrame(streamRafRef.current);
        streamRafRef.current = null;
      }
    };

    const applyBuffered = (patch?: Partial<Turn>) => {
      const chunk = pendingText;
      const reasoningChunk = pendingReasoning;
      const toolDeltas = pendingTools;
      pendingText = "";
      pendingReasoning = "";
      pendingTools = [];
      if (!patch && !chunk && !reasoningChunk && toolDeltas.length === 0) return;
      const firstTokenAt = ttft;
      setTurns((prev) =>
        prev.map((turn) =>
          turn.id === assistantId
            ? {
                ...turn,
                ...patch,
                text: chunk ? turn.text + chunk : turn.text,
                reasoning: reasoningChunk ? turn.reasoning + reasoningChunk : turn.reasoning,
                toolCalls: mergeToolCalls(turn.toolCalls, toolDeltas),
                ttft: firstTokenAt ?? turn.ttft,
                requestId: requestId ?? turn.requestId,
                httpStatus: httpStatus ?? turn.httpStatus,
              }
            : turn,
        ),
      );
    };

    const flushPending = () => {
      streamRafRef.current = null;
      applyBuffered();
    };

    const applyFrame = (frame: string): "stop" | null => {
      const parsed = parseSseFrame(frame);
      if (!parsed) return null;
      const payload = parsed.data.trim();
      if (payload === "[DONE]") return "stop";
      if (!payload) return null;
      let json: unknown;
      try {
        json = JSON.parse(payload);
      } catch {
        return null;
      }
      const delta =
        dialect === "chat" ? chatDelta(json) : messagesDelta(json, parsed.event, toolIndexByBlock);
      if (!delta) return null;
      if (delta.error) throw new Error(delta.error);
      if (delta.text || delta.reasoning || (delta.toolCalls && delta.toolCalls.length > 0)) {
        if (ttft === null) ttft = Math.round(performance.now() - startedAt);
        if (delta.text) pendingText += delta.text;
        if (delta.reasoning) pendingReasoning += delta.reasoning;
        if (delta.toolCalls) pendingTools.push(...delta.toolCalls);
        if (streamRafRef.current === null) {
          streamRafRef.current = window.requestAnimationFrame(flushPending);
        }
      }
      if (delta.prompt !== undefined) promptTokens = delta.prompt;
      if (delta.completion !== undefined) completionTokens = delta.completion;
      return delta.done ? "stop" : null;
    };

    void (async () => {
      try {
        const response = await fetch(endpoint, {
          method: "POST",
          headers,
          body: JSON.stringify(wire),
          signal: controller.signal,
        });
        requestId = response.headers.get("x-request-id");
        httpStatus = response.status;
        if (!response.ok) throw new Error(httpErrorMessage(await response.text(), response.status));

        if (stream) {
          if (!response.body) throw new Error("The gateway returned no response body.");
          reader = response.body.getReader();
          const decoder = new TextDecoder();
          let buffer = "";
          let finished = false;
          while (!finished) {
            const { done, value } = await reader.read();
            if (done) break;
            const chunk = decoder.decode(value, { stream: true });
            raw += chunk;
            buffer = `${buffer}${chunk}`.replace(/\r\n/g, "\n");
            let cut = buffer.indexOf("\n\n");
            while (cut !== -1) {
              const frame = buffer.slice(0, cut);
              buffer = buffer.slice(cut + 2);
              if (applyFrame(frame) === "stop") {
                finished = true;
                break;
              }
              cut = buffer.indexOf("\n\n");
            }
          }
          if (!finished && buffer.trim() !== "") applyFrame(buffer);
          cancelScheduledFlush();
        } else {
          const body = await response.text();
          raw = body;
          const parsed = JSON.parse(body) as {
            choices?: Array<{ message?: { content?: unknown } }>;
            content?: Array<{ text?: unknown }>;
            usage?: {
              prompt_tokens?: unknown;
              completion_tokens?: unknown;
              input_tokens?: unknown;
              output_tokens?: unknown;
            };
          };
          const content =
            dialect === "chat" ? parsed.choices?.[0]?.message?.content : parsed.content?.[0]?.text;
          pendingText = typeof content === "string" ? content : "";
          if (pendingText !== "") ttft = Math.round(performance.now() - startedAt);
          const prompt = parsed.usage?.prompt_tokens ?? parsed.usage?.input_tokens;
          const completion = parsed.usage?.completion_tokens ?? parsed.usage?.output_tokens;
          promptTokens = typeof prompt === "number" ? prompt : null;
          completionTokens = typeof completion === "number" ? completion : null;
        }
        applyBuffered({
          status: "done",
          latency: Math.round(performance.now() - startedAt),
          raw,
          promptTokens,
          completionTokens,
        });
      } catch (error) {
        cancelScheduledFlush();
        const aborted = controller.signal.aborted;
        applyBuffered({
          status: aborted ? "stopped" : "error",
          error: aborted ? null : error instanceof Error ? error.message : String(error),
          latency: Math.round(performance.now() - startedAt),
          raw,
          promptTokens,
          completionTokens,
        });
      } finally {
        cancelScheduledFlush();
        if (reader) await reader.cancel().catch(() => undefined);
        if (abortRef.current === controller) abortRef.current = null;
      }
    })();
  };

  const modelHint = models.isLoading
    ? "Loading the registry…"
    : models.isError
      ? "The model registry could not be loaded."
      : (models.data?.length ?? 0) === 0
        ? "No models are registered yet."
        : undefined;
  const modelLabel = models.data?.find((m) => m.ref === model)?.display ?? model;
  const temperature = parseTemperature(temp, tempInfo.max);
  const topPValue = Number.parseFloat(topP);

  const shellQuote = (value: string) => `'${value.replace(/'/g, "'\\''")}'`;
  const curlHeaders = [
    shellQuote("content-type: application/json"),
    shellQuote(
      dialect === "messages"
        ? "x-api-key: $RROUTER_API_KEY"
        : "authorization: Bearer $RROUTER_API_KEY",
    ),
    ...(dialect === "messages" ? [shellQuote("anthropic-version: 2023-06-01")] : []),
    shellQuote("x-rrouter-playground: 1"),
  ];
  const curlBody = buildWireRequest({
    dialect,
    model: model || "<model>",
    text: draft,
    turns: [],
    systemText: systemPrompt.trim(),
    temperature: temperatureOn && tempInfo.supported ? temperature : undefined,
    effort,
    authKey: "",
    maxTokens,
    topP: topPOn && tempInfo.supported ? topPValue : undefined,
    stream,
  }).wire;
  const curlCommand = [
    `curl -sS ${shellQuote(`${window.location.origin}${ENDPOINTS[dialect]}`)}`,
    ...curlHeaders.map((header) => `  -H ${header}`),
    `  -d ${shellQuote(JSON.stringify(curlBody))}`,
  ].join(" \\\n");

  return (
    <div className="flex w-full flex-col gap-3 lg:h-[calc(100dvh-15.5rem)] lg:min-h-[440px]">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <Heading level={1} className="text-title font-bold tracking-tight text-bgw-ink">
            Playground
          </Heading>
          <p className="mt-0.5 text-caption text-bgw-muted">
            Test models, presets, and routing policies live against your connected providers.
          </p>
        </div>
        <div className="flex items-center gap-2">
          <div
            role="group"
            aria-label="Playground mode"
            className="inline-flex items-center rounded-xl border border-bgw-border bg-bgw-subtle p-1 text-caption font-medium"
          >
            <span className="rounded-lg bg-bgw-surface px-2.5 py-1 font-semibold text-bgw-ink">
              Single
            </span>
            <button
              type="button"
              disabled
              title="Compare mode is not available yet"
              className="rounded-lg px-2.5 py-1 text-bgw-muted opacity-50"
            >
              Compare
            </button>
          </div>
          <Button
            size="sm"
            variant="secondary"
            disabled={turns.length === 0 || streaming}
            onClick={() => {
              pinnedToBottomRef.current = true;
              setScrolledUp(false);
              setTurns([]);
            }}
          >
            <Trash size={13} aria-hidden />
            Clear
          </Button>
        </div>
      </div>

      {models.isError ? <ErrorNote error={models.error} onRetry={() => void models.refetch()} /> : null}
      {key.isError ? (
        <ErrorNote error={key.error} onRetry={() => void key.refetch()} />
      ) : keyMissing && !key.isLoading ? (
        <div className="rounded-xl border border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] px-3 py-2 text-caption text-[var(--color-warn-ink)]">
          This gateway requires a key and the playground's own key was not issued.
        </div>
      ) : null}

      <div className="grid min-h-0 flex-1 grid-cols-1 items-start gap-4 lg:grid-cols-12 lg:items-stretch">
        <section className="flex h-[calc(100dvh-18rem)] min-h-[380px] min-w-0 flex-col overflow-hidden rounded-2xl border border-bgw-border bg-bgw-surface lg:col-span-8 lg:h-auto lg:min-h-0">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-bgw-border bg-bgw-elevated px-4 py-3">
            <div className="flex min-w-0 flex-1 items-center gap-2.5">
              <span className="shrink-0 text-caption font-medium text-bgw-muted">Target:</span>
              <div className="min-w-0 max-w-[280px] flex-1">
                <ModelSelect
                  value={model}
                  onChange={setModel}
                  ariaLabel="model"
                  plain
                  footer={
                    <EffortPicker
                      levels={levels}
                      value={effort}
                      onChange={setEffort}
                      mandatory={mandatory}
                    />
                  }
                />
              </div>
              <span className="hidden shrink-0 rounded bg-bgw-primary-soft px-2 py-0.5 font-mono text-caption font-semibold text-bgw-primary sm:inline">
                {ENDPOINTS[dialect]}
              </span>
            </div>
            <span className="text-caption font-mono text-bgw-muted">
              Key: <span className="font-semibold text-bgw-ink">Playground</span>
            </span>
          </div>

          <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden">
            <div
              ref={transcriptRef}
              onScroll={handleTranscriptScroll}
              className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto overscroll-contain p-4 sm:p-5"
            >
              {turns.length === 0 ? (
                <EmptyPlayground model={modelLabel} onPick={setDraft} />
              ) : (
                turns.map((turn) => <TurnCard key={turn.id} turn={turn} />)
              )}
            </div>
            {scrolledUp && turns.length > 0 ? (
              <div className="pointer-events-none absolute inset-x-0 bottom-3 z-10 flex justify-center">
                <button
                  type="button"
                  onClick={jumpToBottom}
                  className="pointer-events-auto inline-flex items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-surface px-3 py-1.5 text-caption font-medium text-bgw-ink shadow-[var(--shadow-popover)] transition-colors hover:bg-bgw-subtle"
                >
                  <span aria-hidden>↓</span>
                  Jump to bottom
                </button>
              </div>
            ) : null}
          </div>

          <Composer
            draft={draft}
            onDraftChange={setDraft}
            model={model}
            onModelChange={setModel}
            modelLabel={modelLabel}
            modelHint={modelHint}
            effort={effort}
            onEffortChange={setEffort}
            levels={levels}
            mandatory={mandatory}
            dialect={dialect}
            onDialectChange={setDialect}
            systemPrompt={systemPrompt}
            onSystemPromptChange={setSystemPrompt}
            activeTemplateId={activeTemplateId}
            onActiveTemplateIdChange={setActiveTemplateId}
            apiKey={apiKey}
            keyError={key.isError}
            needsKey={needsKey}
            streaming={streaming}
            settingsOpen={settingsOpen}
            onSettingsOpenChange={setSettingsOpen}
            onSend={send}
            onAbortStream={() => abortRef.current?.abort()}
          />
        </section>

        <aside className="flex min-w-0 flex-col gap-3 self-start rounded-2xl border border-bgw-border bg-bgw-surface p-4 lg:col-span-4 lg:max-h-full lg:overflow-y-auto">
          <div className="flex items-center justify-between gap-2">
            <div>
              <h2 className="text-body font-bold text-bgw-ink">Parameters</h2>
              <p className="text-caption text-bgw-muted">
                Sampling is omitted from the request and cURL until enabled.
              </p>
            </div>
            <button
              type="button"
              onClick={() => {
                setTemp("1");
                setTemperatureOn(false);
                setMaxTokens(MAX_OUTPUT_TOKENS);
                setTopP("1");
                setTopPOn(false);
                setStream(true);
              }}
              className="text-caption font-medium text-bgw-primary hover:underline"
            >
              Reset
            </button>
          </div>

          <div className="flex items-center justify-between gap-2">
            <span className="text-caption font-medium text-bgw-muted">Endpoint</span>
            <Segmented
              options={DIALECTS}
              value={dialect}
              onChange={setDialect}
              ariaLabel="endpoint dialect"
            />
          </div>

          <SamplingControl
            label="Temperature"
            toggleLabel="send temperature"
            enabled={temperatureOn}
            onEnabledChange={setTemperatureOn}
            disabled={!tempInfo.supported}
            valueText={temperature.toFixed(2)}
            hint={
              tempInfo.hint ?? (tempInfo.supported ? "Lower is more deterministic." : "Unsupported for this model.")
            }
            min={0}
            max={tempInfo.max}
            step={0.05}
            value={temp}
            onChange={setTemp}
          />

          <SamplingControl
            label="Top-P"
            toggleLabel="send top p"
            enabled={topPOn}
            onEnabledChange={setTopPOn}
            disabled={!tempInfo.supported}
            valueText={topPValue.toFixed(2)}
            hint="Nucleus sampling cutoff."
            min={0}
            max={1}
            step={0.05}
            value={topP}
            onChange={setTopP}
          />

          <label className="flex flex-col gap-1">
            <span className="flex items-center justify-between text-caption">
              <span className="font-medium text-bgw-muted">Max Output Tokens</span>
              <span className="font-mono font-semibold tabular-nums text-bgw-ink">
                {maxTokens.toLocaleString()}
              </span>
            </span>
            <input
              type="range"
              min={256}
              max={MAX_OUTPUT_TOKENS}
              step={256}
              value={maxTokens}
              onChange={(event) => setMaxTokens(Number(event.target.value))}
              aria-label="max output tokens"
              className="w-full accent-[var(--color-accent)]"
            />
            <span className="text-caption text-bgw-muted">
              Capped at {MAX_OUTPUT_TOKENS.toLocaleString()} for the playground.
            </span>
          </label>

          <div className="flex items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-1.5">
            <div>
              <div className="text-caption font-semibold text-bgw-ink">Stream</div>
              <div className="text-caption text-bgw-muted">SSE frames, live tokens</div>
            </div>
            <Toggle checked={stream} onChange={setStream} label="stream responses" size="sm" />
          </div>

          <button
            type="button"
            onClick={() => copyCurl(curlCommand)}
            className="flex w-full items-center justify-center gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2 text-caption font-semibold text-bgw-ink transition-colors hover:bg-bgw-subtle focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
          >
            <Code size={14} aria-hidden />
            {copiedCurl !== null ? "Copied cURL" : "Export as cURL"}
          </button>
        </aside>
      </div>
    </div>
  );
}

function SamplingControl({
  label,
  toggleLabel,
  enabled,
  onEnabledChange,
  disabled,
  valueText,
  hint,
  min,
  max,
  step,
  value,
  onChange,
}: {
  label: string;
  toggleLabel: string;
  enabled: boolean;
  onEnabledChange: (next: boolean) => void;
  disabled: boolean;
  valueText: string;
  hint: string;
  min: number;
  max: number;
  step: number;
  value: string;
  onChange: (next: string) => void;
}) {
  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-center justify-between gap-2 text-caption">
        <span className="flex items-center gap-2 font-medium text-bgw-muted">
          {label}
          <Toggle
            checked={enabled}
            onChange={onEnabledChange}
            label={toggleLabel}
            size="sm"
            disabled={disabled}
          />
        </span>
        <span
          className={
            enabled
              ? "font-mono font-semibold tabular-nums text-bgw-ink"
              : "font-mono font-semibold tabular-nums text-bgw-muted"
          }
        >
          {enabled ? valueText : "Omitted"}
        </span>
      </div>
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={!enabled || disabled}
        onChange={(event) => onChange(event.target.value)}
        aria-label={label.toLowerCase()}
        className="w-full accent-[var(--color-accent)] disabled:opacity-40"
      />
      {enabled ? (
        <span className="text-caption leading-snug text-bgw-muted">{hint}</span>
      ) : null}
    </div>
  );
}
