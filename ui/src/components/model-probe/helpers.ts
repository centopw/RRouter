import type { Detected, Model, ProbeField, ProbeKind, ProbeResult, ProbeStatus } from "../../lib/api";
import { compact } from "../../lib/format";

export const PROBE_KINDS: Array<{
  kind: ProbeKind;
  label: string;
  hint: string;
  expensive?: boolean;
}> = [
  { kind: "context", label: "Context window", hint: "steps 8K→ceiling, then bisects the boundary", expensive: true },
  { kind: "recall", label: "Recall", hint: "needle placed at 0/50/100% of the context", expensive: true },
  { kind: "max_output", label: "Max output", hint: "counts until the model stops" },
  { kind: "vision", label: "Vision", hint: "one tiny red image" },
  { kind: "tools", label: "Tools", hint: "single, no-call and parallel calls" },
  { kind: "reasoning", label: "Reasoning", hint: "a non-memorized riddle, trace seen?" },
  { kind: "structured", label: "Structured output", hint: "strict JSON schema round-trip" },
];

export const DEFAULT_KINDS: ProbeKind[] = PROBE_KINDS.filter((meta) => !meta.expensive).map(
  (meta) => meta.kind,
);

export const CONTEXT_LADDER = [8_192, 16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576];

export const DEFAULT_CEILING = 131_072;
export const MAX_CEILING = 1_048_576;

const SMALL_PROMPT = 256;

export function clampCeiling(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_CEILING;
  return Math.min(MAX_CEILING, Math.max(8_192, Math.round(value)));
}

export function estimateProbeTokens(
  kinds: ProbeKind[],
  ceiling: number,
  knownMaxOutput?: number | null,
): { prompt: number; output: number; total: number } {
  const limit = clampCeiling(ceiling);
  const chosen = new Set(kinds);
  let prompt = 0;
  let output = 0;
  for (const meta of PROBE_KINDS) {
    if (!chosen.has(meta.kind)) continue;
    switch (meta.kind) {
      case "context": {
        prompt += CONTEXT_LADDER.filter((step) => step <= limit).reduce((sum, step) => sum + step, 0);
        prompt += 4 * limit;
        break;
      }
      case "recall":
        prompt += 3 * Math.floor(limit * 0.8);
        break;
      case "max_output":
        prompt += SMALL_PROMPT;
        output += knownMaxOutput ?? 32_768;
        break;
      default:
        prompt += SMALL_PROMPT;
    }
  }
  return { prompt, output, total: prompt + output };
}

export function costNote(
  kinds: ProbeKind[],
  ceiling: number,
  knownMaxOutput?: number | null,
): string {
  const { prompt, output } = estimateProbeTokens(kinds, ceiling, knownMaxOutput);
  if (prompt === 0 && output === 0) return "nothing selected";
  const parts: string[] = [];
  if (prompt > 0) parts.push(`~${compact(prompt)} prompt tokens in`);
  if (output > 0) parts.push(`~${compact(output)} output tokens out`);
  return `up to ${parts.join(", ")} per model`;
}

export type ProbeFacts = Partial<Record<ProbeField, number | boolean | null>>;

export function modelFacts(model: Model): ProbeFacts {
  return {
    context: model.context,
    max_output: model.max_output,
    vision: model.capabilities.vision,
    tools: model.capabilities.tools,
    reasoning: model.capabilities.reasoning,
  };
}

export type DetectedChange = {
  field: ProbeField;
  current: number | boolean | null;
  detected: number | boolean | null;
  changed: boolean;
};

export const APPLY_FIELDS: ProbeField[] = ["context", "max_output", "vision", "tools", "reasoning"];

export function applyableFields(detected: Detected | null): ProbeField[] {
  if (!detected) return [];
  return APPLY_FIELDS.filter((field) => detected[field] != null);
}

export function detectedChanges(detected: Detected | null, current: ProbeFacts): DetectedChange[] {
  return applyableFields(detected).map((field) => {
    const next = detected?.[field] ?? null;
    const now = current[field] ?? null;
    return { field, current: now, detected: next, changed: now !== next };
  });
}

export const FIELD_LABELS: Record<keyof Detected, string> = {
  context: "Context window",
  max_output: "Max output",
  vision: "Vision",
  tools: "Tool calls",
  reasoning: "Reasoning",
  structured: "Structured output",
};

export function formatFact(field: ProbeField, value: number | boolean | null | undefined): string {
  if (value === null || value === undefined) return "—";
  if (typeof value === "boolean") return value ? "yes" : "no";
  return field === "context" || field === "max_output" ? `${compact(value)} tokens` : compact(value);
}

export function runCounts(results: ProbeResult[]): Record<ProbeStatus, number> {
  const counts: Record<ProbeStatus, number> = { pass: 0, fail: 0, error: 0, skipped: 0 };
  for (const result of results) counts[result.status] += 1;
  return counts;
}

export const STATUS_TONE: Record<ProbeStatus, "pos" | "neg" | "warn" | "neutral"> = {
  pass: "pos",
  fail: "neg",
  error: "warn",
  skipped: "neutral",
};

export const KIND_LABEL: Record<ProbeKind, string> = Object.fromEntries(
  PROBE_KINDS.map((meta) => [meta.kind, meta.label]),
) as Record<ProbeKind, string>;
