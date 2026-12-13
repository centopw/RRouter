import { compact } from "./format";

export type PayloadDialect =
  | "openai_chat"
  | "openai_responses"
  | "anthropic_messages"
  | "unknown";

export type PayloadField = { label: string; value: string };

export type PayloadSystem = { text: string; bytes: number };

export type PayloadTool = {
  name: string;
  description: string;
  bytes: number;
  group: string;
};

export type PayloadToolGroup = {
  name: string;
  bytes: number;
  tools: PayloadTool[];
};

export type PayloadPart =
  | { kind: "text"; text: string }
  | { kind: "image"; label: string }
  | { kind: "file"; label: string }
  | { kind: "tool_call"; name: string; arguments: string }
  | { kind: "tool_result"; name: string | null; text: string }
  | { kind: "data"; json: string };

export type PayloadTurn = { role: string; parts: PayloadPart[] };

export type PayloadDoc = {
  dialect: PayloadDialect;
  parsed: boolean;
  truncated: boolean;
  header: PayloadField[];
  system: PayloadSystem | null;
  tools: PayloadToolGroup[];
  turns: PayloadTurn[];
  raw: string;
};

export type ResponseDoc = {
  parsed: boolean;
  truncated: boolean;
  streamed: boolean;
  raw: string;
  blocks: PayloadPart[];
  usage: PayloadField[];
  finish: string | null;
  error: string | null;
};

type Scan<T> = { value: T; index: number; complete: boolean };

const TRUNC_SUFFIX = /\n\n\[captured body truncated: kept \d+ of \d+ bytes\]\s*$/;
const MAX_DEPTH = 128;

export function stripTruncationSuffix(text: string): { text: string; hadSuffix: boolean } {
  if (!TRUNC_SUFFIX.test(text)) return { text, hadSuffix: false };
  return { text: text.replace(TRUNC_SUFFIX, ""), hadSuffix: true };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function asArray(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

function asString(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function asNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function sizeOf(value: unknown): number {
  if (typeof value === "string") return value.length;
  try {
    return JSON.stringify(value)?.length ?? 0;
  } catch {
    return 0;
  }
}

export function prettyJson(value: unknown): string {
  try {
    return JSON.stringify(value, null, 2) ?? "";
  } catch {
    return "";
  }
}

function prettyArguments(value: unknown): string {
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (trimmed === "") return "";
    try {
      return JSON.stringify(JSON.parse(trimmed), null, 2) ?? trimmed;
    } catch {
      return value;
    }
  }
  return prettyJson(value);
}

function skipWs(s: string, start: number): number {
  let i = start;
  while (i < s.length) {
    const ch = s.charAt(i);
    if (ch === " " || ch === "\t" || ch === "\n" || ch === "\r") i += 1;
    else break;
  }
  return i;
}

function scanString(s: string, start: number): Scan<string> {
  let i = start + 1;
  let out = "";
  while (i < s.length) {
    const ch = s.charAt(i);
    if (ch === '"') return { value: out, index: i + 1, complete: true };
    if (ch === "\\") {
      const next = s.charAt(i + 1);
      if (next === "") return { value: out, index: i, complete: false };
      switch (next) {
        case "n":
          out += "\n";
          break;
        case "t":
          out += "\t";
          break;
        case "r":
          out += "\r";
          break;
        case "b":
          out += "\b";
          break;
        case "f":
          out += "\f";
          break;
        case "u": {
          const hex = s.slice(i + 2, i + 6);
          if (!/^[0-9a-fA-F]{4}$/.test(hex)) return { value: out, index: s.length, complete: false };
          out += String.fromCharCode(Number.parseInt(hex, 16));
          i += 4;
          break;
        }
        default:
          out += next;
      }
      i += 2;
      continue;
    }
    out += ch;
    i += 1;
  }
  return { value: out, index: i, complete: false };
}

function scanObject(
  s: string,
  start: number,
  depth: number,
): Scan<Record<string, unknown>> {
  const obj: Record<string, unknown> = {};
  let i = start + 1;
  while (true) {
    i = skipWs(s, i);
    if (i >= s.length) return { value: obj, index: i, complete: false };
    const ch = s.charAt(i);
    if (ch === "}") return { value: obj, index: i + 1, complete: true };
    if (ch === ",") {
      i += 1;
      continue;
    }
    if (ch !== '"') return { value: obj, index: i, complete: false };
    const key = scanString(s, i);
    if (!key.complete) return { value: obj, index: key.index, complete: false };
    i = skipWs(s, key.index);
    if (s.charAt(i) !== ":") return { value: obj, index: i, complete: false };
    const val = scanValue(s, i + 1, depth + 1);
    obj[key.value] = val.value;
    if (!val.complete) return { value: obj, index: val.index, complete: false };
    i = val.index;
  }
}

function scanArray(s: string, start: number, depth: number): Scan<unknown[]> {
  const arr: unknown[] = [];
  let i = start + 1;
  while (true) {
    i = skipWs(s, i);
    if (i >= s.length) return { value: arr, index: i, complete: false };
    const ch = s.charAt(i);
    if (ch === "]") return { value: arr, index: i + 1, complete: true };
    if (ch === ",") {
      i += 1;
      continue;
    }
    const val = scanValue(s, i, depth + 1);
    if (val.value !== null) arr.push(val.value);
    if (!val.complete) return { value: arr, index: val.index, complete: false };
    i = val.index;
  }
}

function scanPrimitive(s: string, start: number): Scan<unknown> {
  const rest = s.slice(start);
  for (const [token, value] of [
    ["true", true],
    ["false", false],
    ["null", null],
  ] as const) {
    if (rest.startsWith(token)) return { value, index: start + token.length, complete: true };
  }
  const match = /^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(rest);
  if (match) {
    return { value: Number(match[0]), index: start + match[0].length, complete: true };
  }
  return { value: null, index: start, complete: false };
}

function scanValue(s: string, start: number, depth: number): Scan<unknown> {
  const i = skipWs(s, start);
  if (i >= s.length || depth > MAX_DEPTH) return { value: null, index: i, complete: false };
  const ch = s.charAt(i);
  if (ch === "{") return scanObject(s, i, depth);
  if (ch === "[") return scanArray(s, i, depth);
  if (ch === '"') return scanString(s, i);
  return scanPrimitive(s, i);
}

export function parseJsonLenient(text: string): { value: unknown; parsed: boolean; partial: boolean } {
  const trimmed = text.trim();
  if (trimmed === "") return { value: null, parsed: false, partial: false };
  const first = trimmed.charAt(0);
  if (first === "{" || first === "[") {
    const scan = scanValue(trimmed, 0, 0);
    return { value: scan.value, parsed: true, partial: !scan.complete };
  }
  try {
    return { value: JSON.parse(trimmed), parsed: true, partial: false };
  } catch {
    return { value: null, parsed: false, partial: false };
  }
}

function detectDialect(body: Record<string, unknown>): PayloadDialect {
  if (body.input !== undefined || body.instructions !== undefined) return "openai_responses";
  if (body.system !== undefined && Array.isArray(body.messages)) return "anthropic_messages";
  if (Array.isArray(body.messages)) {
    for (const message of body.messages) {
      if (!isRecord(message)) continue;
      for (const block of asArray(message.content)) {
        const type = isRecord(block) ? asString(block.type) : null;
        if (type === "tool_use" || type === "tool_result" || type === "tool_use_id") {
          return "anthropic_messages";
        }
      }
    }
    return "openai_chat";
  }
  return "unknown";
}

function headerFor(body: Record<string, unknown>): PayloadField[] {
  const out: PayloadField[] = [];
  const model = asString(body.model);
  if (model) out.push({ label: "Model", value: model });
  if (body.stream === true) out.push({ label: "Stream", value: "on" });
  const max =
    asNumber(body.max_tokens) ??
    asNumber(body.max_output_tokens) ??
    asNumber(body.max_completion_tokens);
  if (max !== null) out.push({ label: "Max tokens", value: compact(max) });
  const temperature = asNumber(body.temperature);
  if (temperature !== null) out.push({ label: "Temperature", value: String(temperature) });
  const topP = asNumber(body.top_p);
  if (topP !== null) out.push({ label: "Top P", value: String(topP) });
  const reasoning = reasoningLabel(body);
  if (reasoning) out.push({ label: "Reasoning", value: reasoning });
  return out;
}

function reasoningLabel(body: Record<string, unknown>): string | null {
  const effort = asString(body.reasoning_effort);
  if (effort) return effort;
  const reasoning = body.reasoning;
  if (isRecord(reasoning)) {
    return asString(reasoning.effort) ?? asString(reasoning.summary) ?? asString(reasoning.type);
  }
  return null;
}

function groupName(name: string): string {
  const match = /^mcp__(.+?)__/.exec(name);
  return match ? match[1]! : "builtin";
}

function contentParts(content: unknown): PayloadPart[] {
  if (typeof content === "string") {
    return content === "" ? [] : [{ kind: "text", text: content }];
  }
  if (Array.isArray(content)) {
    const parts: PayloadPart[] = [];
    for (const block of content) {
      if (typeof block === "string") {
        parts.push({ kind: "text", text: block });
        continue;
      }
      if (!isRecord(block)) continue;
      const type = asString(block.type);
      if (type === "text" || type === "input_text" || type === "output_text") {
        parts.push({ kind: "text", text: asString(block.text) ?? "" });
      } else if (type !== null && type.includes("image")) {
        parts.push({ kind: "image", label: imageLabel(block) });
      } else if (type === "document" || type === "file" || type === "input_file") {
        parts.push({ kind: "file", label: fileLabel(block) });
      } else {
        parts.push({ kind: "data", json: prettyJson(block) });
      }
    }
    return parts;
  }
  if (isRecord(content)) return [{ kind: "data", json: prettyJson(content) }];
  return [];
}

function textOnly(content: unknown): string {
  return contentParts(content)
    .filter((part): part is { kind: "text"; text: string } => part.kind === "text")
    .map((part) => part.text)
    .join("\n");
}

function imageLabel(block: Record<string, unknown>): string {
  const image = isRecord(block.image_url) ? asString(block.image_url.url) : null;
  const source = isRecord(block.source) ? asString(block.source.media_type) : null;
  const media = asString(block.media_type) ?? source;
  const url = image ?? asString(block.url);
  if (url && url.startsWith("data:")) {
    const comma = url.indexOf(",");
    return `image · ${url.slice(5, comma === -1 ? undefined : comma)}`;
  }
  return `image · ${media ?? (url ? "url" : "inline")}`;
}

function fileLabel(block: Record<string, unknown>): string {
  const source = isRecord(block.source) ? block.source : null;
  const media = asString(block.media_type) ?? (source ? asString(source.media_type) : null);
  const name = asString(block.filename) ?? asString(block.name);
  return `file · ${name ?? media ?? "inline"}`;
}

type RawTool = { tool: unknown; namespace?: string };

function rawTools(body: Record<string, unknown>, dialect: PayloadDialect): RawTool[] {
  const raw: RawTool[] = [];
  for (const tool of asArray(body.tools)) raw.push({ tool });
  if (dialect === "openai_responses") {
    for (const item of asArray(body.input)) {
      if (isRecord(item) && item.type === "additional_tools") {
        const namespace = asString(item.name) ?? undefined;
        for (const tool of asArray(item.tools)) raw.push({ tool, namespace });
      }
    }
  }
  return raw;
}

function toolName(tool: Record<string, unknown>): string {
  if (isRecord(tool.function)) {
    const name = asString(tool.function.name);
    if (name) return name;
  }
  return asString(tool.name) ?? asString(tool.type) ?? "tool";
}

function toolDescription(tool: Record<string, unknown>): string {
  if (isRecord(tool.function)) {
    const description = asString(tool.function.description);
    if (description) return description;
  }
  return asString(tool.description) ?? "";
}

function buildTools(body: Record<string, unknown>, dialect: PayloadDialect): PayloadTool[] {
  const out: PayloadTool[] = [];
  const push = (tool: unknown, namespace?: string) => {
    if (!isRecord(tool)) return;
    const name = toolName(tool);
    out.push({
      name,
      description: toolDescription(tool),
      bytes: sizeOf(tool),
      group: namespace ?? groupName(name),
    });
  };
  for (const { tool, namespace } of rawTools(body, dialect)) {
    if (
      isRecord(tool) &&
      tool.type === "namespace" &&
      Array.isArray(tool.tools)
    ) {
      const ns = asString(tool.name) ?? namespace;
      for (const child of tool.tools) push(child, ns);
      continue;
    }
    push(tool, namespace);
  }
  return out;
}

export function groupTools(tools: PayloadTool[]): PayloadToolGroup[] {
  const groups = new Map<string, PayloadTool[]>();
  for (const tool of tools) {
    const bucket = groups.get(tool.group);
    if (bucket) bucket.push(tool);
    else groups.set(tool.group, [tool]);
  }
  return [...groups.entries()]
    .map(([name, list]) => ({
      name,
      bytes: list.reduce((sum, tool) => sum + tool.bytes, 0),
      tools: [...list].sort((a, b) => b.bytes - a.bytes || a.name.localeCompare(b.name)),
    }))
    .sort((a, b) => b.bytes - a.bytes || a.name.localeCompare(b.name));
}

function systemText(body: Record<string, unknown>, dialect: PayloadDialect): string {
  if (dialect === "anthropic_messages") {
    const system = body.system;
    if (typeof system === "string") return system;
    return asArray(system)
      .map((block) => (isRecord(block) ? asString(block.text) ?? "" : ""))
      .filter(Boolean)
      .join("\n");
  }
  if (dialect === "openai_responses") {
    const chunks: string[] = [];
    const instructions = asString(body.instructions);
    if (instructions) chunks.push(instructions);
    for (const item of asArray(body.input)) {
      if (!isRecord(item)) continue;
      const role = asString(item.role);
      if (item.type === "message" && (role === "system" || role === "developer")) {
        chunks.push(textOnly(item.content));
      }
    }
    return chunks.filter(Boolean).join("\n");
  }
  const chunks: string[] = [];
  for (const message of asArray(body.messages)) {
    if (!isRecord(message)) continue;
    const role = asString(message.role);
    if (role === "system" || role === "developer") chunks.push(textOnly(message.content));
  }
  return chunks.filter(Boolean).join("\n");
}

function chatTurns(body: Record<string, unknown>): PayloadTurn[] {
  const turns: PayloadTurn[] = [];
  const names = new Map<string, string>();
  for (const message of asArray(body.messages)) {
    if (!isRecord(message)) continue;
    const role = asString(message.role) ?? "unknown";
    if (role === "system" || role === "developer") continue;
    if (role === "tool" || role === "function") {
      const id = asString(message.tool_call_id);
      const name = id ? names.get(id) ?? null : asString(message.name);
      turns.push({
        role: "tool",
        parts: [{ kind: "tool_result", name, text: resultText(message.content) }],
      });
      continue;
    }
    const parts = contentParts(message.content);
    for (const call of asArray(message.tool_calls)) {
      if (!isRecord(call)) continue;
      const name = isRecord(call.function)
        ? asString(call.function.name) ?? "tool"
        : asString(call.name) ?? "tool";
      const id = asString(call.id);
      if (id) names.set(id, name);
      parts.push({
        kind: "tool_call",
        name,
        arguments: prettyArguments(isRecord(call.function) ? call.function.arguments : call.arguments),
      });
    }
    if (isRecord(message.function_call)) {
      parts.push({
        kind: "tool_call",
        name: asString(message.function_call.name) ?? "tool",
        arguments: prettyArguments(message.function_call.arguments),
      });
    }
    turns.push({ role, parts });
  }
  return turns;
}

function anthropicTurns(body: Record<string, unknown>): PayloadTurn[] {
  const turns: PayloadTurn[] = [];
  const names = new Map<string, string>();
  for (const message of asArray(body.messages)) {
    if (!isRecord(message)) continue;
    const role = asString(message.role) ?? "unknown";
    const parts: PayloadPart[] = [];
    if (typeof message.content === "string") {
      if (message.content) parts.push({ kind: "text", text: message.content });
    } else {
      for (const block of asArray(message.content)) {
        if (!isRecord(block)) continue;
        const type = asString(block.type);
        if (type === "text") {
          parts.push({ kind: "text", text: asString(block.text) ?? "" });
        } else if (type === "tool_use") {
          const name = asString(block.name) ?? "tool";
          const id = asString(block.id);
          if (id) names.set(id, name);
          parts.push({ kind: "tool_call", name, arguments: prettyArguments(block.input) });
        } else if (type === "tool_result") {
          const id = asString(block.tool_use_id);
          const name = id ? names.get(id) ?? null : null;
          parts.push({ kind: "tool_result", name, text: resultText(block.content) });
        } else if (type !== null && type.includes("image")) {
          parts.push({ kind: "image", label: imageLabel(block) });
        } else if (type === "document" || type === "file") {
          parts.push({ kind: "file", label: fileLabel(block) });
        } else {
          parts.push({ kind: "data", json: prettyJson(block) });
        }
      }
    }
    turns.push({ role, parts });
  }
  return turns;
}

function responsesTurns(body: Record<string, unknown>): PayloadTurn[] {
  const input = body.input;
  if (typeof input === "string") {
    return input ? [{ role: "user", parts: [{ kind: "text", text: input }] }] : [];
  }
  const turns: PayloadTurn[] = [];
  const names = new Map<string, string>();
  for (const item of asArray(input)) {
    if (!isRecord(item)) continue;
    const type = asString(item.type) ?? "message";
    if (type === "message") {
      const role = asString(item.role) ?? "user";
      if (role === "system" || role === "developer") continue;
      turns.push({ role, parts: contentParts(item.content) });
    } else if (type === "function_call" || type === "custom_tool_call" || type === "mcp_call") {
      const name = asString(item.name) ?? "tool";
      const id = asString(item.call_id) ?? asString(item.id);
      if (id) names.set(id, name);
      const args =
        item.arguments ?? item.input ?? (isRecord(item.custom) ? item.custom.input : undefined);
      turns.push({ role: "assistant", parts: [{ kind: "tool_call", name, arguments: prettyArguments(args) }] });
    } else if (
      type === "function_call_output" ||
      type === "custom_tool_call_output" ||
      type === "mcp_call_output"
    ) {
      const id = asString(item.call_id) ?? asString(item.id);
      const name = asString(item.name) ?? (id ? names.get(id) ?? null : null);
      turns.push({ role: "tool", parts: [{ kind: "tool_result", name, text: resultText(item.output) }] });
    } else if (type === "additional_tools") {
      continue;
    } else {
      turns.push({ role: "other", parts: [{ kind: "data", json: prettyJson(item) }] });
    }
  }
  return turns;
}

function resultText(value: unknown): string {
  if (typeof value === "string") return value;
  if (Array.isArray(value)) return textOnly(value) || prettyJson(value);
  if (isRecord(value)) return textOnly(value.content) || prettyJson(value);
  return value === null || value === undefined ? "" : String(value);
}

export function parsePayload(
  text: string,
  options: { dialectHint?: PayloadDialect; truncated?: boolean } = {},
): PayloadDoc {
  const stripped = stripTruncationSuffix(text);
  const { value, parsed, partial } = parseJsonLenient(stripped.text);
  const truncated = Boolean(options.truncated) || stripped.hadSuffix || partial;
  const body = isRecord(value) ? value : {};
  const hinted = options.dialectHint ?? "unknown";
  const dialect = hinted !== "unknown" ? hinted : detectDialect(body);
  const system = systemText(body, dialect);
  const tools = dialect === "unknown" ? [] : groupTools(buildTools(body, dialect));
  const turns =
    dialect === "openai_chat"
      ? chatTurns(body)
      : dialect === "anthropic_messages"
        ? anthropicTurns(body)
        : dialect === "openai_responses"
          ? responsesTurns(body)
          : [];
  return {
    dialect,
    parsed: parsed && dialect !== "unknown",
    truncated,
    header: headerFor(body),
    system: system ? { text: system, bytes: sizeOf(system) } : null,
    tools,
    turns,
    raw: text,
  };
}

function usageFields(usage: unknown): PayloadField[] {
  if (!isRecord(usage)) return [];
  const out: PayloadField[] = [];
  const input = asNumber(usage.input_tokens) ?? asNumber(usage.prompt_tokens);
  const output = asNumber(usage.output_tokens) ?? asNumber(usage.completion_tokens);
  const total = asNumber(usage.total_tokens);
  const details = isRecord(usage.prompt_tokens_details) ? usage.prompt_tokens_details : null;
  const cached =
    asNumber(usage.cache_read_input_tokens) ??
    (details ? asNumber(details.cached_tokens) : null);
  if (input !== null) out.push({ label: "Input tokens", value: input.toLocaleString() });
  if (output !== null) out.push({ label: "Output tokens", value: output.toLocaleString() });
  if (cached !== null) out.push({ label: "Cached read", value: cached.toLocaleString() });
  if (total !== null) out.push({ label: "Total tokens", value: total.toLocaleString() });
  return out;
}

function jsonResponse(body: Record<string, unknown>, dialect: PayloadDialect): ResponseDoc {
  const blocks: PayloadPart[] = [];
  let usage: PayloadField[] = [];
  let finish: string | null = null;
  let error: string | null = null;

  if (isRecord(body.error)) error = asString(body.error.message) ?? prettyJson(body.error);
  else if (typeof body.error === "string") error = body.error;

  if (dialect === "anthropic_messages") {
    for (const block of asArray(body.content)) {
      if (!isRecord(block)) continue;
      const type = asString(block.type);
      if (type === "text") blocks.push({ kind: "text", text: asString(block.text) ?? "" });
      else if (type === "tool_use") {
        blocks.push({
          kind: "tool_call",
          name: asString(block.name) ?? "tool",
          arguments: prettyArguments(block.input),
        });
      } else if (type !== null && type.includes("image")) {
        blocks.push({ kind: "image", label: imageLabel(block) });
      } else if (type === "document" || type === "file") {
        blocks.push({ kind: "file", label: fileLabel(block) });
      }
    }
    usage = usageFields(body.usage);
    finish = asString(body.stop_reason);
  } else if (dialect === "openai_responses") {
    for (const item of asArray(body.output)) {
      if (!isRecord(item)) continue;
      const type = asString(item.type) ?? "message";
      if (type === "message") blocks.push(...contentParts(item.content));
      else if (type === "function_call" || type === "custom_tool_call" || type === "mcp_call") {
        blocks.push({
          kind: "tool_call",
          name: asString(item.name) ?? "tool",
          arguments: prettyArguments(item.arguments ?? item.input),
        });
      }
    }
    usage = usageFields(body.usage);
    finish = asString(body.status);
  } else {
    const choices = asArray(body.choices);
    for (const choice of choices) {
      if (!isRecord(choice)) continue;
      const message = isRecord(choice.message) ? choice.message : {};
      blocks.push(...contentParts(message.content));
      for (const call of asArray(message.tool_calls)) {
        if (!isRecord(call)) continue;
        blocks.push({
          kind: "tool_call",
          name: isRecord(call.function)
            ? asString(call.function.name) ?? "tool"
            : asString(call.name) ?? "tool",
          arguments: prettyArguments(isRecord(call.function) ? call.function.arguments : call.arguments),
        });
      }
      finish = asString(choice.finish_reason) ?? finish;
      if (choices.length > 1) break;
    }
    usage = usageFields(body.usage);
  }

  const structured = blocks.length > 0 || usage.length > 0 || error !== null;
  return {
    parsed: structured,
    truncated: false,
    streamed: false,
    raw: "",
    blocks,
    usage,
    finish,
    error,
  };
}

type SseState = {
  text: string;
  calls: Map<number, { name: string; args: string }>;
  usage: Record<string, unknown> | null;
  finish: string | null;
};

function appendDelta(state: SseState, text: unknown) {
  if (typeof text === "string") state.text += text;
}

function collectSse(text: string, dialect: PayloadDialect): SseState {
  const state: SseState = { text: "", calls: new Map(), usage: null, finish: null };
  for (const rawLine of text.split(/\r?\n/)) {
    if (!rawLine.startsWith("data:")) continue;
    const payload = rawLine.slice(5).trim();
    if (payload === "" || payload === "[DONE]") continue;
    let event: unknown;
    try {
      event = JSON.parse(payload);
    } catch {
      continue;
    }
    if (!isRecord(event)) continue;
    if (dialect === "anthropic_messages" || asString(event.type)?.startsWith("message_") ||
        asString(event.type)?.startsWith("content_block_")) {
      const type = asString(event.type);
      if (type === "message_start" && isRecord(event.message)) {
        state.usage = isRecord(event.message.usage) ? event.message.usage : state.usage;
      } else if (type === "content_block_start" && isRecord(event.content_block)) {
        if (event.content_block.type === "tool_use") {
          const index = asNumber(event.index) ?? 0;
          state.calls.set(index, {
            name: asString(event.content_block.name) ?? "tool",
            args: "",
          });
        }
      } else if (type === "content_block_delta" && isRecord(event.delta)) {
        if (asString(event.delta.type) === "text_delta") appendDelta(state, event.delta.text);
        if (asString(event.delta.type) === "input_json_delta") {
          const index = asNumber(event.index) ?? 0;
          const call = state.calls.get(index);
          if (call) call.args += asString(event.delta.partial_json) ?? "";
        }
      } else if (type === "message_delta") {
        if (isRecord(event.delta)) state.finish = asString(event.delta.stop_reason) ?? state.finish;
        if (isRecord(event.usage)) state.usage = event.usage;
      }
      continue;
    }
    const choices = asArray(event.choices);
    if (choices.length > 0) {
      for (const choice of choices) {
        if (!isRecord(choice)) continue;
        const delta = isRecord(choice.delta) ? choice.delta : {};
        appendDelta(state, delta.content);
        for (const call of asArray(delta.tool_calls)) {
          if (!isRecord(call)) continue;
          const index = asNumber(call.index) ?? 0;
          const existing = state.calls.get(index) ?? { name: "tool", args: "" };
          if (isRecord(call.function)) {
            existing.name = asString(call.function.name) ?? existing.name;
            existing.args += asString(call.function.arguments) ?? "";
          }
          state.calls.set(index, existing);
        }
        state.finish = asString(choice.finish_reason) ?? state.finish;
      }
      if (isRecord(event.usage)) state.usage = event.usage;
      continue;
    }
    const response = isRecord(event.response) ? event.response : null;
    if (response) {
      if (Array.isArray(response.output)) {
        for (const item of response.output) {
          if (isRecord(item) && item.type === "message") {
            appendDelta(state, textOnly(item.content));
          }
        }
      }
      if (isRecord(response.usage)) state.usage = response.usage;
      state.finish = asString(response.status) ?? state.finish;
    } else {
      const type = asString(event.type);
      if (type === "response.output_text.delta") appendDelta(state, event.delta);
      else if (type === "response.completed") state.finish = "completed";
      if (isRecord(event.usage)) state.usage = event.usage;
    }
  }
  return state;
}

export function parseResponse(
  text: string,
  options: { dialectHint?: PayloadDialect; truncated?: boolean } = {},
): ResponseDoc {
  const stripped = stripTruncationSuffix(text);
  const base = { raw: text, truncated: Boolean(options.truncated) || stripped.hadSuffix };
  const trimmed = stripped.text.trim();
  if (trimmed === "") {
    return { ...base, parsed: false, streamed: false, blocks: [], usage: [], finish: null, error: null };
  }
  const dialect = options.dialectHint ?? "unknown";
  const streamed = /^data:|^event:/m.test(trimmed);
  if (streamed) {
    let state = collectSse(stripped.text, dialect);
    if (dialect === "unknown") {
      for (const candidate of ["openai_chat", "anthropic_messages", "openai_responses"] as const) {
        const probe = collectSse(stripped.text, candidate);
        if (probe.text.length > state.text.length) {
          state = probe;
          break;
        }
      }
    }
    const blocks: PayloadPart[] = [];
    if (state.text) blocks.push({ kind: "text", text: state.text });
    for (const call of state.calls.values()) {
      blocks.push({ kind: "tool_call", name: call.name, arguments: prettyArguments(call.args) });
    }
    return {
      ...base,
      parsed: blocks.length > 0 || state.usage !== null,
      streamed: true,
      blocks,
      usage: usageFields(state.usage),
      finish: state.finish,
      error: null,
    };
  }
  const { value, parsed } = parseJsonLenient(stripped.text);
  if (!parsed || !isRecord(value)) {
    return {
      ...base,
      parsed: false,
      streamed: false,
      blocks: [],
      usage: [],
      finish: null,
      error: null,
    };
  }
  const guessed =
    dialect !== "unknown"
      ? dialect
      : value.output !== undefined
        ? "openai_responses"
        : value.content !== undefined && value.choices === undefined
          ? "anthropic_messages"
          : "openai_chat";
  const doc = jsonResponse(value, guessed);
  return { ...doc, ...base, parsed: doc.parsed };
}
