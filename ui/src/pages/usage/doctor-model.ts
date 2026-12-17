import { ApiError } from "../../lib/api";
import type {
  DoctorFinding,
  DoctorFindingSeverity,
  DoctorFindingSource,
  DoctorRun,
  DoctorState,
} from "../../lib/api";
import type { BadgeTone } from "../../components/ui";
import { compact } from "../../lib/format";
import { formatUsdEstimate } from "./context-waste-model";

export const DOCTOR_PRIVACY_NOTE =
  "Sends aggregate metrics only — tool and MCP names, counts, sizes, ratios, cost estimates and your compression settings. Never prompts, messages or tool output.";

export const DOCTOR_INTERVAL_OPTIONS = [
  { value: "0", hours: 0, label: "Manual only" },
  { value: "6", hours: 6, label: "6h" },
  { value: "12", hours: 12, label: "12h" },
  { value: "24", hours: 24, label: "24h" },
  { value: "72", hours: 72, label: "72h" },
  { value: "168", hours: 168, label: "168h" },
] as const;

export type DoctorModeBadge = {
  label: string;
  tone: BadgeTone;
  tooltip: string;
};

export type DoctorSourceBadge = {
  label: string;
  tone: BadgeTone;
};

export type DoctorToastMessage = {
  title: string;
  detail: string;
};

export function formatShortCountdown(secs: number): string {
  const clamped = Number.isFinite(secs) && secs > 0 ? Math.floor(secs) : 0;
  if (clamped < 60) return "<1m";
  if (clamped < 3600) return `${Math.max(1, Math.round(clamped / 60))}m`;
  if (clamped < 86_400) return `${Math.max(1, Math.round(clamped / 3600))}h`;
  return `${Math.max(1, Math.round(clamped / 86_400))}d`;
}

export function formatRelativePast(
  ts: number,
  nowSecs = Math.floor(Date.now() / 1000),
): string {
  const secs = Math.max(0, Math.floor(nowSecs - ts));
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86_400) return `${Math.floor(secs / 3600)}h ago`;
  return `${Math.floor(secs / 86_400)}d ago`;
}

export function formatDoctorStatusLine(
  doctor: Pick<DoctorState, "enabled" | "interval_hours" | "running" | "next_run_at">,
  nowSecs = Math.floor(Date.now() / 1000),
): string {
  if (!doctor.enabled) return "Off";
  if (doctor.interval_hours === 0) {
    return doctor.running ? "Manual only · running now" : "Manual only";
  }
  const cadence = `Every ${doctor.interval_hours}h`;
  if (doctor.running) return `${cadence} · running now`;
  if (doctor.next_run_at !== null) {
    const remaining = Math.max(0, Math.floor(doctor.next_run_at - nowSecs));
    if (remaining < 60) return `${cadence} · next run soon`;
    return `${cadence} · next run in ${formatShortCountdown(remaining)}`;
  }
  return cadence;
}

export function formatLastRunLabel(
  lastRun: DoctorRun | null,
  nowSecs = Math.floor(Date.now() / 1000),
): string | null {
  if (!lastRun) return null;
  if (lastRun.status === "running") return "Running now";
  const ts = lastRun.finished_at ?? lastRun.started_at;
  return `Last run ${formatRelativePast(ts, nowSecs)}`;
}

export function doctorModeBadge(lastRun: DoctorRun | null): DoctorModeBadge | null {
  if (!lastRun || lastRun.mode !== "rules") return null;
  return {
    label: "rules only",
    tone: lastRun.error ? "warn" : "neutral",
    tooltip: lastRun.error ?? "No analysis model configured; ran deterministic rules only.",
  };
}

export function doctorSourceBadge(source: DoctorFindingSource): DoctorSourceBadge {
  if (source === "llm") return { label: "AI", tone: "accent" };
  return { label: "rule", tone: "neutral" };
}

export function doctorSeverityTone(severity: DoctorFindingSeverity): "warn" | "info" {
  const normalized = String(severity).toLowerCase();
  if (
    normalized === "warn" ||
    normalized === "warning" ||
    normalized === "high" ||
    normalized === "error" ||
    normalized === "critical"
  ) {
    return "warn";
  }
  return "info";
}

export function sortDoctorFindings(findings: ReadonlyArray<DoctorFinding>): DoctorFinding[] {
  return [...findings].sort((a, b) => {
    if (a.priority !== b.priority) return a.priority - b.priority;
    const sevA = doctorSeverityTone(a.severity) === "warn" ? 0 : 1;
    const sevB = doctorSeverityTone(b.severity) === "warn" ? 0 : 1;
    if (sevA !== sevB) return sevA - sevB;
    const tokA = a.est_tokens_saved ?? -1;
    const tokB = b.est_tokens_saved ?? -1;
    if (tokA !== tokB) return tokB - tokA;
    return a.fingerprint.localeCompare(b.fingerprint);
  });
}

export function partitionDoctorFindings(findings: ReadonlyArray<DoctorFinding>): {
  active: DoctorFinding[];
  dismissed: DoctorFinding[];
} {
  const sorted = sortDoctorFindings(findings);
  const active: DoctorFinding[] = [];
  const dismissed: DoctorFinding[] = [];
  for (const finding of sorted) {
    if (finding.dismissed) dismissed.push(finding);
    else active.push(finding);
  }
  return { active, dismissed };
}

export function formatFindingImpact(
  finding: Pick<DoctorFinding, "est_tokens_saved" | "est_usd_cached" | "est_usd_uncached">,
): string | null {
  const parts: string[] = [];
  if (finding.est_tokens_saved !== null && Number.isFinite(finding.est_tokens_saved)) {
    parts.push(`Est. ${compact(finding.est_tokens_saved)} tokens`);
  }
  const hasCached = finding.est_usd_cached !== null && Number.isFinite(finding.est_usd_cached);
  const hasUncached =
    finding.est_usd_uncached !== null && Number.isFinite(finding.est_usd_uncached);
  if (hasCached && hasUncached) {
    parts.push(
      `cached ≈ ${formatUsdEstimate(finding.est_usd_cached!)} · uncached ≈ ${formatUsdEstimate(finding.est_usd_uncached!)}`,
    );
  } else if (hasCached) {
    parts.push(`cached ≈ ${formatUsdEstimate(finding.est_usd_cached!)}`);
  } else if (hasUncached) {
    parts.push(`uncached ≈ ${formatUsdEstimate(finding.est_usd_uncached!)}`);
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function formatCooldownSeconds(secs: number): string {
  const total = Number.isFinite(secs) && secs > 0 ? Math.ceil(secs) : 0;
  if (total < 60) return `${total}s`;
  const mins = Math.floor(total / 60);
  const remSecs = total % 60;
  if (mins < 60) return remSecs > 0 ? `${mins}m ${remSecs}s` : `${mins}m`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hours}h ${remMins}m` : `${hours}h`;
}

function readBodyRecord(body: unknown): Record<string, unknown> | null {
  return typeof body === "object" && body !== null && !Array.isArray(body)
    ? (body as Record<string, unknown>)
    : null;
}

function readErrorText(body: Record<string, unknown> | null, fallback: string): string {
  if (!body) return fallback;
  if (typeof body.error === "string" && body.error.trim()) return body.error.trim();
  const nested = readBodyRecord(body.error);
  if (nested && typeof nested.message === "string" && nested.message.trim()) {
    return nested.message.trim();
  }
  return fallback;
}

export function doctorRunErrorToast(error: unknown): DoctorToastMessage {
  if (error instanceof ApiError) {
    const body = readBodyRecord(error.body);
    const detail = readErrorText(body, error.message);
    if (error.status === 409) {
      return {
        title: "Context Doctor is already running",
        detail,
      };
    }
    if (error.status === 429) {
      const retryAfter =
        body && typeof body.retry_after === "number" && Number.isFinite(body.retry_after)
          ? body.retry_after
          : null;
      return {
        title: "Context Doctor is in cooldown",
        detail:
          retryAfter !== null && retryAfter > 0
            ? `${detail} Try again in ${formatCooldownSeconds(retryAfter)}.`
            : detail,
      };
    }
    return {
      title: "Could not start Context Doctor",
      detail,
    };
  }
  return {
    title: "Could not start Context Doctor",
    detail: error instanceof Error ? error.message : String(error),
  };
}
