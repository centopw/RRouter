import { cx } from "../../lib/cx";
import { Badge, type BadgeSize, type BadgeTone } from "../atoms/Badge";
import { Dot, type DotTone } from "../atoms/Dot";

export type HealthStatus =
  | "healthy"
  | "warning"
  | "failing"
  | "exhausted"
  | "disabled"
  | "inactive"
  | "unavailable"
  | "info"
  | "at_risk"
  | "degraded"
  | "no_limit"
  | "loading"
  | "admin_only"
  | "routed"
  | "hidden"
  | "not_in_preset";

export type HealthBadgeSpec = {
  label: string;
  tone: BadgeTone;
  dot: DotTone;
  hollow?: boolean;
};

export const HEALTH_STATUS: Record<HealthStatus, HealthBadgeSpec> = {
  healthy: { label: "Healthy", tone: "pos", dot: "pos" },
  warning: { label: "Warning", tone: "warn", dot: "warn" },
  failing: { label: "Failing", tone: "neg", dot: "neg" },
  exhausted: { label: "Exhausted", tone: "neg", dot: "neg" },
  disabled: { label: "Disabled", tone: "neutral", dot: "muted", hollow: true },
  inactive: { label: "Inactive", tone: "neutral", dot: "muted", hollow: true },
  unavailable: { label: "Unavailable", tone: "warn", dot: "warn" },
  info: { label: "Info", tone: "info", dot: "info" },
  at_risk: { label: "Running low", tone: "warn", dot: "warn" },
  degraded: { label: "Degraded", tone: "warn", dot: "warn" },
  no_limit: { label: "No limit", tone: "neutral", dot: "muted" },
  loading: { label: "Checking…", tone: "neutral", dot: "muted" },
  admin_only: { label: "Active", tone: "neutral", dot: "muted" },
  routed: { label: "Routed", tone: "pos", dot: "pos" },
  hidden: { label: "Hidden", tone: "neutral", dot: "muted", hollow: true },
  not_in_preset: { label: "Not in preset", tone: "neutral", dot: "muted", hollow: true },
};

export type HealthBadgeProps = {
  status: HealthStatus;
  label?: string;
  tone?: BadgeTone;
  size?: BadgeSize;
  title?: string;
  className?: string;
};

function dotForTone(tone: BadgeTone): DotTone {
  return tone === "neutral" ? "muted" : tone;
}

export function HealthBadge({
  status,
  label,
  tone,
  size = "sm",
  title,
  className,
}: HealthBadgeProps) {
  const spec = HEALTH_STATUS[status];
  const resolvedTone = tone ?? spec.tone;
  const resolvedDot = tone ? dotForTone(tone) : spec.dot;
  const resolvedLabel = label ?? spec.label;
  const useHollow = Boolean(spec.hollow) && tone === undefined;

  return (
    <Badge tone={resolvedTone} size={size} title={title} className={className}>
      <span className="inline-flex min-w-0 items-center gap-1.5">
        {useHollow ? (
          <span
            aria-hidden
            className={cx("inline-block h-1.5 w-1.5 shrink-0 rounded-full border border-faint")}
          />
        ) : (
          <Dot tone={resolvedDot} className="shrink-0" />
        )}
        <span className="min-w-0 truncate">{resolvedLabel}</span>
      </span>
    </Badge>
  );
}
