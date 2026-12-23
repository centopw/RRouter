import type { RequestAttempt, UsageEvent } from "../../lib/api";
import { splitRef, usd } from "../../lib/format";

export type RouteStep =
  | { kind: "combo"; name: string; strategy: string; models: string[] }
  | { kind: "pool"; reference: string; models: string[] }
  | { kind: "alias"; name: string; target: string }
  | { kind: "fallback"; from: string; to: string; reason: string }
  | { kind: "note"; text: string };

export type CandidateState = "chosen" | "tried" | "skipped";

export type PathCandidate = {
  ref: string;
  state: CandidateState;
  reason: string | null;
  attempts: RequestAttempt[];
};

export type PathHop =
  | { kind: "combo"; name: string; strategy: string; candidates: PathCandidate[] }
  | { kind: "pool"; reference: string; candidates: PathCandidate[] }
  | { kind: "alias"; name: string; target: string }
  | { kind: "fallback"; from: string; to: string; reason: string }
  | { kind: "note"; text: string };

export type RequestPath = {
  hops: PathHop[];
  loose: RequestAttempt[];
  answered: RequestAttempt | null;
  last: RequestAttempt | null;
  total: number;
};

export type Figure = { label: string; value: string; note: string | null; quiet?: boolean };

export type HeroSummary = {
  tone: "mint" | "coral";
  sentence: string;
  detail: string | null;
  error: string | null;
  next: string | null;
};

export function timeText(value: number): string {
  return value >= 1000 ? `${(value / 1000).toFixed(1)} s` : `${Math.round(value)} ms`;
}

export function errorText(error: string | null): string | null {
  if (!error) return null;
  const text = error.trim();
  const start = text.indexOf("{");
  if (start >= 0) {
    try {
      const message = innerMessage(JSON.parse(text.slice(start)));
      if (message) return message;
    } catch {
      return text;
    }
  }
  return text;
}

function innerMessage(value: unknown): string | null {
  if (!value || typeof value !== "object") return null;
  const record = value as Record<string, unknown>;
  if (typeof record.message === "string" && record.message.trim() !== "") return record.message.trim();
  return innerMessage(record.error);
}

export function attemptLine(
  attempt: Pick<RequestAttempt, "attempt" | "status" | "latency_ms">,
  tries: number,
): string {
  const status = attempt.status === 0 ? "No response" : String(attempt.status);
  const timing = attempt.latency_ms > 0 ? ` in ${timeText(attempt.latency_ms)}` : "";
  return `${tries > 1 ? `Try ${attempt.attempt} · ` : ""}${status}${timing}`;
}

export type AttemptGroup = {
  ref: string;
  status: number;
  attempts: RequestAttempt[];
};

export function groupAttempts(
  attempts: readonly RequestAttempt[],
  refOf: (attempt: RequestAttempt) => string,
): AttemptGroup[] {
  const groups: AttemptGroup[] = [];
  for (const attempt of attempts) {
    const ref = refOf(attempt);
    const last = groups[groups.length - 1];
    const previous = last?.attempts[last.attempts.length - 1];
    if (
      last &&
      previous &&
      last.ref === ref &&
      last.status === attempt.status &&
      previous.attempt + 1 === attempt.attempt
    ) {
      last.attempts.push(attempt);
    } else {
      groups.push({ ref, status: attempt.status, attempts: [attempt] });
    }
  }
  return groups;
}

export function groupLine(group: AttemptGroup, tries: number): string {
  if (group.attempts.length === 1) return attemptLine(group.attempts[0]!, tries);
  const each = group.status === 0 ? "no answer each time" : `${group.status} each time`;
  return `Tried ${group.attempts.length} times · ${each}`;
}

export function groupError(group: AttemptGroup): string | null {
  for (const attempt of group.attempts) {
    const message = errorText(attempt.error);
    if (message) return message;
  }
  return null;
}

export function parseRouteStep(text: string): RouteStep {
  const combo = /^combo (.+) \(([^)]*)\): (.*)$/.exec(text);
  if (combo) {
    return { kind: "combo", name: combo[1]!, strategy: combo[2]!, models: splitModels(combo[3]!) };
  }
  const pool = /^free pool (.+): (.*)$/.exec(text);
  if (pool) {
    return { kind: "pool", reference: pool[1]!, models: splitModels(pool[2]!) };
  }
  const fallback = /^fallback (.+) -> (.+) \(([^)]*)\)$/.exec(text);
  if (fallback) {
    return { kind: "fallback", from: fallback[1]!, to: fallback[2]!, reason: fallback[3]! };
  }
  const alias = /^alias (.+) -> (.+)$/.exec(text);
  if (alias) {
    return { kind: "alias", name: alias[1]!, target: alias[2]! };
  }
  return { kind: "note", text };
}

function splitModels(list: string): string[] {
  return list
    .split(",")
    .map((entry) => entry.trim())
    .filter(Boolean);
}

export function attemptMatches(candidate: string, attempt: RequestAttempt): boolean {
  const ref = candidate.trim();
  return ref === attempt.model || ref === `${attempt.provider}/${attempt.model}`;
}

export function buildRequestPath(
  route: readonly string[],
  attempts: readonly RequestAttempt[],
  resolvedRef: string,
): RequestPath {
  const answered =
    [...attempts].reverse().find((attempt) => attempt.status > 0 && attempt.status < 400) ?? null;
  const used = new Set<RequestAttempt>();
  const candidate = (ref: string): PathCandidate => {
    const own = attempts.filter((attempt) => !used.has(attempt) && attemptMatches(ref, attempt));
    own.forEach((attempt) => used.add(attempt));
    const chosen =
      sameRef(ref, resolvedRef) || (answered !== null && own.includes(answered));
    return {
      ref,
      state: chosen ? "chosen" : own.length > 0 ? "tried" : "skipped",
      reason: null,
      attempts: own,
    };
  };

  const hops: PathHop[] = route.map((line) => {
    const step = parseRouteStep(line);
    switch (step.kind) {
      case "combo":
        return {
          kind: "combo",
          name: step.name,
          strategy: step.strategy,
          candidates: step.models.map(candidate),
        };
      case "pool":
        return {
          kind: "pool",
          reference: step.reference,
          candidates: step.models.map(candidate),
        };
      default:
        return step;
    }
  });

  for (const hop of hops) {
    if (hop.kind !== "fallback") continue;
    for (const earlier of hops) {
      if (earlier.kind !== "combo" && earlier.kind !== "pool") continue;
      const source = earlier.candidates.find(
        (entry) => entry.reason === null && entry.state !== "chosen" && sameRef(entry.ref, hop.from),
      );
      if (source) {
        source.reason = hop.reason;
        break;
      }
    }
  }

  return {
    hops,
    loose: attempts.filter((attempt) => !used.has(attempt)),
    answered,
    last: attempts.at(-1) ?? null,
    total: attempts.length,
  };
}

function sameRef(left: string, right: string): boolean {
  if (!right) return false;
  if (left.trim() === right.trim()) return true;
  const target = splitRef(right.trim());
  const ref = splitRef(left.trim());
  if (target.provider === null || ref.provider === null) return target.id === ref.id;
  return target.provider === ref.provider && target.id === ref.id;
}

export function attemptLabel(attempt: RequestAttempt): string {
  const { provider, id } = splitRef(attempt.model);
  return `${provider ?? attempt.provider}/${id}`;
}

export function ordinal(n: number): string {
  const rest = n % 100;
  if (rest >= 11 && rest <= 13) return `${n}th`;
  switch (n % 10) {
    case 1:
      return `${n}st`;
    case 2:
      return `${n}nd`;
    case 3:
      return `${n}rd`;
    default:
      return `${n}th`;
  }
}

export function didFail(row: Pick<UsageEvent, "status" | "error">): boolean {
  return row.status === 0 || row.status >= 400 || row.error !== null;
}

export function isMeasured(
  row: Pick<UsageEvent, "status" | "error" | "latency_ms" | "ttft_ms">,
): boolean {
  return !didFail(row) && row.ttft_ms > 0 && row.ttft_ms < row.latency_ms;
}

export function heroSummary(
  row: Pick<UsageEvent, "status" | "error" | "latency_ms" | "ttft_ms" | "output_tokens">,
  answered: { provider: string; attempts: number; model: string },
): HeroSummary {
  if (!didFail(row)) {
    const rate = isMeasured(row) ? tokensPerSecondLabel(row.output_tokens, row.latency_ms - row.ttft_ms) : null;
    return {
      tone: "mint",
      sentence:
        answered.attempts > 1
          ? `Answered on the ${ordinal(answered.attempts)} try by ${answered.provider}`
          : `${answered.provider} answered in ${timeText(row.latency_ms)}`,
      detail: rate ? `${answered.model} · ${rate}` : answered.model,
      error: null,
      next: null,
    };
  }
  return {
    tone: "coral",
    sentence:
      row.status === 0 ? `${answered.provider} never answered` : `${answered.provider} refused it: ${row.status}`,
    detail: null,
    error: errorText(row.error),
    next: advice(row.status, row.error),
  };
}

export function advice(status: number, error: string | null): string | null {
  if (/context|too many tokens|maximum.*token|prompt is too long/i.test(error ?? "")) {
    return "The request is longer than the model's context window. Trim it, or route it to a larger model.";
  }
  switch (status) {
    case 0:
      return "The upstream never answered. Replay it; if it repeats, check the account's endpoint on Providers.";
    case 401:
      return "The account's credentials were rejected. Replace them on the provider account.";
    case 403:
      return "The account is not allowed this model. Check its plan on the provider account.";
    case 404:
      return "The upstream has no such model or path. Check the account's base URL and model list.";
    case 408:
      return "The upstream timed out. Replay it, or raise the timeout in Settings › Runtime.";
    case 413:
      return "The request was too large for the account. Trim the payload.";
    case 429:
      return "The account is at its limit. Wait for the reset, or add another account to the provider.";
    case 499:
      return "The client hung up before the answer finished.";
    case 500:
    case 502:
    case 503:
    case 504:
      return "The upstream failed. Replay it; if it repeats, take the account out on Providers.";
    default:
      return null;
  }
}

export function requestFigures(
  row: Pick<
    UsageEvent,
    | "input_tokens"
    | "output_tokens"
    | "cache_read_tokens"
    | "cache_write_tokens"
    | "reasoning_tokens"
    | "reasoning_effort"
    | "cost_micros"
  >,
): Figure[] {
  const figures: Figure[] = [];
  if (row.input_tokens > 0) {
    figures.push({
      label: "Tokens in",
      value: row.input_tokens.toLocaleString(),
      note: cacheNote(row.cache_read_tokens, row.cache_write_tokens),
    });
  }
  if (row.output_tokens > 0) {
    figures.push({
      label: "Tokens out",
      value: row.output_tokens.toLocaleString(),
      note: reasoningNote(row.reasoning_tokens, row.reasoning_effort),
    });
  }
  if (figures.length === 0) return figures;
  figures.push({
    label: "Cost",
    value: row.cost_micros > 0 ? usd(row.cost_micros) : "No price known",
    note: null,
    quiet: row.cost_micros <= 0,
  });
  return figures;
}

function cacheNote(read: number, write: number): string | null {
  const parts = [];
  if (read > 0) parts.push(`${read.toLocaleString()} from cache`);
  if (write > 0) parts.push(`${write.toLocaleString()} written`);
  return parts.length > 0 ? parts.join(" · ") : null;
}

function reasoningNote(tokens: number, effort: string | null): string | null {
  if (tokens > 0) {
    return effort ? `${tokens.toLocaleString()} reasoning · ${effort}` : `${tokens.toLocaleString()} reasoning`;
  }
  return effort ? `${effort} effort` : null;
}

export function tokensPerSecondLabel(
  outputTokens: number | null | undefined,
  generationMs: number | null | undefined,
): string | null {
  if (!outputTokens || !generationMs || outputTokens <= 0 || generationMs <= 0) return null;
  const rate = Math.round(outputTokens / (generationMs / 1000));
  return rate > 0 && Number.isFinite(rate) ? `${rate} tok/s` : null;
}

export function positionText(label: string): string {
  return label.replace(/\s*\/\s*/, " of ");
}
