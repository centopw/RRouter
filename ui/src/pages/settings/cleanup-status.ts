import { useQuery } from "@tanstack/react-query";
import { api } from "../../lib/api";
import { duration } from "../../lib/format";

export type LimitKind = "usage" | "attempts" | "captures" | "audit" | "system_logs";

export type LimitSource = "settings" | "config" | "usage" | "default";

export type RetentionLimit = {
  days: number;
  source: LimitSource;
};

export type CleanupRun = {
  started_at: number;
  finished_at: number;
  trigger: "manual" | "automatic";
  removed: Record<string, number>;
  errors: Record<string, string>;
};

export type RetentionStatus = {
  limits: Record<LimitKind, RetentionLimit>;
  active: boolean;
  next_due_at: number | null;
  runs: CleanupRun[];
};

export type SweepReport = Record<string, number | Record<string, string> | undefined>;

export const MAX_RETENTION_DAYS = 3650;

export type StoredRetention = {
  record_attempts?: boolean;
  record_audit?: boolean;
  usage_retention_days?: number | null;
  attempts_retention_days?: number | null;
  audit_retention_days?: number | null;
  system_log_retention_days?: number | null;
};

export type RetentionDraft = {
  record_attempts: boolean;
  record_audit: boolean;
  usage_retention_days: string;
  attempts_retention_days: string;
  audit_retention_days: string;
  system_log_retention_days: string;
};

export type RetentionPatch = {
  record_attempts?: boolean;
  record_audit?: boolean;
  usage_retention_days?: number | null;
  attempts_retention_days?: number | null;
  audit_retention_days?: number | null;
  system_log_retention_days?: number | null;
};

const DAY_FIELDS = [
  "usage_retention_days",
  "attempts_retention_days",
  "audit_retention_days",
  "system_log_retention_days",
] as const;

type DayField = (typeof DAY_FIELDS)[number];

export const RETENTION_STATUS_KEY = ["retention-status"] as const;

export function useRetentionStatus() {
  return useQuery({
    queryKey: RETENTION_STATUS_KEY,
    queryFn: () => api.get<RetentionStatus>("/api/settings/retention"),
    retry: false,
    refetchInterval: (query) => (query.state.data?.active === true ? 2_000 : 60_000),
  });
}

function asText(value: number | null | undefined): string {
  return typeof value === "number" ? String(value) : "";
}

export function parseDays(value: string): number | null | "invalid" {
  const trimmed = value.trim();
  if (trimmed === "") return null;
  if (!/^\d+$/.test(trimmed)) return "invalid";
  const days = Number(trimmed);
  return days <= MAX_RETENTION_DAYS ? days : "invalid";
}

export function dayError(value: string): string | undefined {
  return parseDays(value) === "invalid"
    ? `Use a whole number of days from 0 to ${MAX_RETENTION_DAYS}.`
    : undefined;
}

export function sameDays(left: string, right: string): boolean {
  const a = parseDays(left);
  const b = parseDays(right);
  if (a === "invalid" || b === "invalid") return left.trim() === right.trim();
  return a === b;
}

export function draftFrom(stored: StoredRetention): RetentionDraft {
  return {
    record_attempts: stored.record_attempts ?? true,
    record_audit: stored.record_audit ?? true,
    usage_retention_days: asText(stored.usage_retention_days),
    attempts_retention_days: asText(stored.attempts_retention_days),
    audit_retention_days: asText(stored.audit_retention_days),
    system_log_retention_days: asText(stored.system_log_retention_days),
  };
}

export function draftDiffers(left: RetentionDraft, right: RetentionDraft): boolean {
  return (
    left.record_attempts !== right.record_attempts ||
    left.record_audit !== right.record_audit ||
    DAY_FIELDS.some((key) => !sameDays(left[key], right[key]))
  );
}

function dayPatch(
  patch: RetentionPatch,
  key: DayField,
  draft: RetentionDraft,
  base: RetentionDraft,
): boolean {
  if (sameDays(draft[key], base[key])) return true;
  const days = parseDays(draft[key]);
  if (days === "invalid") return false;
  patch[key] = days;
  return true;
}

export function patchFrom(draft: RetentionDraft, base: RetentionDraft): RetentionPatch | null {
  const patch: RetentionPatch = {};
  if (draft.record_attempts !== base.record_attempts) patch.record_attempts = draft.record_attempts;
  if (draft.record_audit !== base.record_audit) patch.record_audit = draft.record_audit;
  const valid = DAY_FIELDS.every((key) => dayPatch(patch, key, draft, base));
  if (!valid || Object.keys(patch).length === 0) return null;
  return patch;
}

export const KIND_NAME: Record<string, string> = {
  usage: "usage rows",
  attempts: "attempts",
  captures: "captured bodies",
  audit: "audit events",
  system_logs: "log lines",
};

const KIND_ONE: Record<string, string> = {
  usage: "usage row",
  attempts: "attempt",
  captures: "captured body",
  audit: "audit event",
  system_logs: "log line",
};

const SOURCE_NOTE: Record<LimitSource, string> = {
  settings: "set here",
  config: "from the config file",
  usage: "follows the usage window",
  default: "the built-in default",
};

export function keptDays(limit: RetentionLimit): number | null {
  return limit.days > 0 ? limit.days : null;
}

export function limitLine(limit: RetentionLimit): string {
  const days = keptDays(limit);
  const kept = days === null ? "nothing is deleted" : days === 1 ? "1 day kept" : `${days} days kept`;
  return `${kept} · ${SOURCE_NOTE[limit.source] ?? SOURCE_NOTE.default}`;
}

export function latestRun(runs: ReadonlyArray<CleanupRun>): CleanupRun | null {
  let latest: CleanupRun | null = null;
  for (const run of runs) {
    if (latest === null || run.started_at > latest.started_at) latest = run;
  }
  return latest;
}

export function removedFor(run: CleanupRun | null, kind: string): number {
  return run?.removed?.[kind] ?? 0;
}

export function tookText(run: CleanupRun): string {
  const secs = Math.max(0, run.finished_at - run.started_at);
  return secs < 60 ? `${Math.round(secs)}s` : duration(secs);
}

export function relative(ts: number, nowSec: number): string {
  const secs = Math.max(0, nowSec - ts);
  if (secs < 60) return "just now";
  if (secs < 3_600) return `${Math.floor(secs / 60)} min ago`;
  if (secs < 86_400) return `${Math.floor(secs / 3_600)} h ago`;
  return `${Math.floor(secs / 86_400)} d ago`;
}

export function removedText(removed: Record<string, number>): string {
  const parts = Object.entries(removed)
    .filter(([, count]) => typeof count === "number" && count > 0)
    .map(([kind, count]) => `${count} ${count === 1 ? KIND_ONE[kind] ?? kind : KIND_NAME[kind] ?? kind}`);
  return parts.length > 0 ? parts.join(" · ") : "Nothing was old enough to delete";
}

export function errorText(errors: Record<string, string>): string[] {
  return Object.entries(errors).map(([kind, message]) => `${KIND_NAME[kind] ?? kind}: ${message}`);
}

export function lastRunLine(run: CleanupRun | null, nowSec: number): string {
  if (run === null) return "No clean-up has run yet";
  const trigger = run.trigger === "manual" ? "Run by hand" : "Automatic";
  return `${trigger} ${relative(run.started_at, nowSec)}, took ${tookText(run)}`;
}

export function dueLine(next: number | null, nowSec: number): string {
  if (next === null) return "No clean-up is scheduled";
  if (next <= nowSec) return "A clean-up is due and the next check runs within five minutes";
  return `Next clean-up in ${duration(Math.max(60, next - nowSec))}`;
}

export function captureCleanupLine(status: RetentionStatus, nowSec: number): string {
  if (status.active) return "A clean-up is running now";
  const run = latestRun(status.runs);
  if (run === null) return "No clean-up has run yet";
  const failure = run.errors?.captures;
  if (typeof failure === "string" && failure.length > 0) {
    return `The last clean-up could not delete old captures: ${failure}`;
  }
  const count = removedFor(run, "captures");
  const what = count === 0 ? "no captured bodies" : count === 1 ? "1 captured body" : `${count} captured bodies`;
  return `The last clean-up, ${relative(run.started_at, nowSec)}, removed ${what}`;
}

export function sweepOutcome(report: SweepReport): { removed: string; errors: string[] } {
  const counts: Record<string, number> = {};
  let failures: Record<string, string> = {};
  for (const [key, value] of Object.entries(report)) {
    if (typeof value === "number") counts[key] = value;
    else if (key === "errors" && value !== undefined) failures = value as Record<string, string>;
  }
  return { removed: removedText(counts), errors: errorText(failures) };
}
