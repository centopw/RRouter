import { playgroundHeaders } from "../../lib/api";
import type { Turn } from "./turn-card";

export const DIALECTS = [
  { id: "chat", label: "Chat" },
  { id: "messages", label: "Messages" },
] as const;

export type Dialect = (typeof DIALECTS)[number]["id"];

export const ENDPOINTS: Record<Dialect, string> = {
  chat: "/v1/chat/completions",
  messages: "/v1/messages",
};

export const MAX_OUTPUT_TOKENS = 2048;

export function parseTemperature(value: string, max = 2): number {
  const parsed = Number.parseFloat(value);
  if (!Number.isFinite(parsed)) return Math.min(1, max);
  return Math.min(max, Math.max(0, parsed));
}

export function describeTemperature(
  selected: { provider: string } | undefined,
  dialect: Dialect,
  reasoningOn: boolean,
): { max: number; supported: boolean; hint?: string } {
  const claude = selected?.provider === "claude" || selected?.provider === "anthropic";
  const max = claude || dialect === "messages" ? 1 : 2;
  const supported =
    selected !== undefined && selected.provider !== "codex" && !(claude && reasoningOn);
  const hint = !selected
    ? "Choose a model first."
    : selected.provider === "codex"
      ? "Codex rejects sampling controls; the gateway omits temperature."
      : claude && reasoningOn
        ? "Claude omits temperature while thinking is on."
        : dialect === "messages"
          ? "Messages accepts 0–1."
          : undefined;
  return { max, supported, hint };
}

export function buildWireRequest({
  dialect,
  model,
  text,
  turns,
  systemText,
  temperature,
  effort,
  authKey,
  maxTokens,
  topP,
  stream,
}: {
  dialect: Dialect;
  model: string;
  text: string;
  turns: Turn[];
  systemText: string;
  temperature: number | undefined;
  effort: string;
  authKey: string;
  maxTokens: number;
  topP: number | undefined;
  stream: boolean;
}) {
  const history = turns
    .filter((turn) => turn.role === "user" || turn.status === "done")
    .filter((turn) => turn.text.trim() !== "")
    .map((turn) => ({ role: turn.role, content: turn.text }));
  const messages = [...history, { role: "user" as const, content: text }];

  const wire: Record<string, unknown> = { model, stream };
  if (temperature !== undefined) wire.temperature = temperature;
  if (topP !== undefined) wire.top_p = topP;
  if (dialect === "chat") wire.max_tokens = maxTokens;
  if (effort !== "") {
    if (dialect === "chat") wire.reasoning_effort = effort;
    else if (effort === "none") wire.thinking = { type: "disabled" };
    else wire.output_config = { effort };
  }
  if (dialect === "chat") {
    wire.messages = systemText ? [{ role: "system", content: systemText }, ...messages] : messages;
  } else {
    wire.max_tokens = maxTokens;
    wire.messages = messages;
    if (systemText) wire.system = systemText;
  }

  const headers: Record<string, string> = {
    "content-type": "application/json",
    ...playgroundHeaders(ENDPOINTS[dialect]),
  };
  if (dialect === "messages") headers["anthropic-version"] = "2023-06-01";
  if (authKey) {
    if (dialect === "messages") headers["x-api-key"] = authKey;
    else headers.authorization = `Bearer ${authKey}`;
  }
  return { wire, headers };
}
