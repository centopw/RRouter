import { useEffect, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { Button, ErrorNote, PageHeader } from "../components/ui";
import { splitRef } from "../lib/format";
import { findModelRef } from "../lib/model-ref";
import { useModels, usePlaygroundKey, useSystem, useTemplates } from "../lib/queries";
import { Composer } from "./playground/composer";
import { PlaygroundHero } from "./playground/hero";
import { InstructionsTile } from "./playground/instructions-tile";
import { LastReplyTile, ModelTile, RequestTile, type Sampling } from "./playground/request-tiles";
import {
  ENDPOINTS,
  MAX_OUTPUT_TOKENS,
  buildWireRequest,
  describeTemperature,
  parseTemperature,
  type Dialect,
} from "./playground/request";
import {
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
  const [temp, setTemp] = useState<Sampling>({ on: false, value: "1" });
  const [maxTokens, setMaxTokens] = useState(MAX_OUTPUT_TOKENS);
  const [topP, setTopP] = useState<Sampling>({ on: false, value: "1" });
  const [stream, setStream] = useState(true);
  const [effort, setEffort] = useState("");
  const [draft, setDraft] = useState("");
  const [turns, setTurns] = useState<Turn[]>([]);
  const [scrolledUp, setScrolledUp] = useState(false);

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
    }
    const next = new URLSearchParams(searchParams);
    next.delete("template");
    setSearchParams(next, { replace: true });
  }, [templateParam, templates.data, searchParams, setSearchParams]);

  useEffect(() => {
    if (!promptParam) return;
    setSystemPrompt(promptParam);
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
    if (Number.parseFloat(temp.value) > tempInfo.max) setTemp({ ...temp, value: String(tempInfo.max) });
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

  const sampling = {
    temperature: temp.on && tempInfo.supported ? parseTemperature(temp.value, tempInfo.max) : undefined,
    topP: topP.on && tempInfo.supported ? Number.parseFloat(topP.value) : undefined,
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
      ...sampling,
      effort,
      authKey: apiKey.trim(),
      maxTokens,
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
    ...sampling,
    effort,
    authKey: "",
    maxTokens,
    stream,
  }).wire;
  const curlCommand = [
    `curl -sS ${shellQuote(`${window.location.origin}${ENDPOINTS[dialect]}`)}`,
    ...curlHeaders.map((header) => `  -H ${header}`),
    `  -d ${shellQuote(JSON.stringify(curlBody))}`,
  ].join(" \\\n");

  const provider = selected?.provider ?? splitRef(model).provider ?? "";
  const lastReply = turns.filter((turn) => turn.role === "assistant" && turn.latency !== null).at(-1);

  return (
    <div className="flex w-full flex-col gap-2.5 lg:h-[calc(100dvh-1.25rem)] lg:min-h-[440px]">
      <PageHeader
        title="Playground"
        actions={
          turns.length === 0 ? null : <Button
            variant="secondary"
            disabled={streaming}
            onClick={() => {
              pinnedToBottomRef.current = true;
              setScrolledUp(false);
              setTurns([]);
            }}
          >
            New chat
          </Button>
        }
      />

      {models.isError ? <ErrorNote error={models.error} onRetry={() => void models.refetch()} /> : null}
      {key.isError ? (
        <ErrorNote error={key.error} onRetry={() => void key.refetch()} />
      ) : keyMissing && !key.isLoading ? (
        <div className="rounded-2xl bg-[var(--color-warn-tint)] px-[22px] py-4 text-body text-[var(--color-warn-ink)]">
          This gateway requires a key and the playground's own key was not issued.
        </div>
      ) : null}

      <div className="grid min-h-0 flex-1 grid-cols-1 gap-2.5 lg:grid-cols-12">
        <div className="flex min-h-0 min-w-0 flex-col gap-2.5 lg:col-span-7 lg:overflow-y-auto xl:col-span-8">
          {turns.length === 0 ? (
            <PlaygroundHero provider={provider} modelLabel={modelLabel} onPick={setDraft} />
          ) : (
            <section
              aria-label="Conversation"
              className="relative flex min-h-[320px] flex-1 flex-col overflow-hidden rounded-2xl bg-surface max-lg:max-h-[62dvh]"
            >
              <div
                ref={transcriptRef}
                onScroll={handleTranscriptScroll}
                className="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto overscroll-contain px-[22px] py-5"
              >
                {turns.map((turn) => <TurnCard key={turn.id} turn={turn} />)}
              </div>
              {scrolledUp ? (
                <Button variant="secondary" className="absolute bottom-3 left-1/2 -translate-x-1/2" onClick={jumpToBottom}>
                  Go to latest
                </Button>
              ) : null}
            </section>
          )}
          <Composer
            draft={draft}
            onDraftChange={setDraft}
            model={model}
            modelLabel={modelLabel}
            apiKey={apiKey}
            needsKey={needsKey}
            streaming={streaming}
            roomy={turns.length === 0}
            onSend={send}
            onAbortStream={() => abortRef.current?.abort()}
          />
        </div>

        <aside
          aria-label="Test settings"
          className="flex min-h-0 min-w-0 flex-col gap-2.5 lg:col-span-5 lg:overflow-y-auto lg:rounded-2xl xl:col-span-4"
        >
          <ModelTile
            provider={provider}
            model={model}
            onModelChange={setModel}
            hint={modelHint}
            levels={levels}
            effort={effort}
            onEffortChange={setEffort}
            mandatory={mandatory}
          />
          {lastReply ? <LastReplyTile turn={lastReply} /> : null}
          <InstructionsTile
            value={systemPrompt}
            onChange={setSystemPrompt}
            activeTemplateId={activeTemplateId}
            onActiveTemplateIdChange={setActiveTemplateId}
          />
          <RequestTile
            dialect={dialect}
            onDialectChange={setDialect}
            temperature={temp}
            onTemperatureChange={setTemp}
            temperatureMax={tempInfo.max}
            temperatureHint={tempInfo.hint}
            topP={topP}
            onTopPChange={setTopP}
            samplingSupported={tempInfo.supported}
            maxTokens={maxTokens}
            onMaxTokensChange={setMaxTokens}
            stream={stream}
            onStreamChange={setStream}
            apiKey={apiKey}
            curl={curlCommand}
          />
        </aside>
      </div>
    </div>
  );
}
