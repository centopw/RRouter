import type { LimitSource, RetentionLimit } from "./cleanup-status";

export const SUGGESTED_CAPTURE_DAYS = 7;

export type CaptureRetention = {
  days: number | null;
  source: LimitSource;
};

export type CaptureRetentionWarning = {
  title: string;
  body: string;
  action: string;
};

function daysText(days: number): string {
  return days === 1 ? "a day" : `${days} days`;
}

export function effectiveCapture(limit: RetentionLimit): CaptureRetention {
  return { days: limit.days > 0 ? limit.days : null, source: limit.source };
}

export function retentionHeadline(retention: CaptureRetention): string {
  if (retention.days === null) return "Kept with no limit";
  return retention.days === 1 ? "Kept 1 day" : `Kept ${retention.days} days`;
}

export function retentionOrigin(retention: CaptureRetention): string {
  const own = retention.days !== null ? daysText(retention.days) : null;
  if (retention.source === "settings") {
    return own === null
      ? "Your own limit for captured bodies is 0, which means never delete them."
      : "Your own limit for captured bodies, set below. It overrides the usage window.";
  }
  if (retention.source === "config") {
    return own === null
      ? "The gateway's config file keeps captured bodies until someone deletes them. A limit here overrides it."
      : `The gateway's config file keeps captured bodies for ${own}. A limit here overrides it.`;
  }
  if (retention.source === "usage") {
    return own === null
      ? "Captured bodies have no limit of their own, and usage history is set to keep everything."
      : `Captured bodies have no limit of their own, so they follow usage history: ${own}.`;
  }
  return own === null
    ? "Nothing limits captured bodies: RRouter keeps everything until a limit is set."
    : `Captured bodies follow the built-in default of ${own} until a limit is set.`;
}

export function retentionWarning(
  retention: CaptureRetention,
  capturing: boolean,
): CaptureRetentionWarning | null {
  if (retention.days !== null) return null;
  const cause =
    retention.source === "settings"
      ? "The limit for captured bodies is 0."
      : retention.source === "usage"
        ? "Nothing limits captured bodies, and usage history keeps everything."
        : retention.source === "config"
          ? "Neither settings nor usage history limits captured bodies, and the config file keeps them."
          : "No limit is set anywhere, so captured bodies are kept.";
  const outcome = capturing
    ? "Every prompt and reply stays in this gateway's database until someone deletes it by hand."
    : "Once capture is on, every prompt and reply would stay in this gateway's database until someone deletes it by hand.";
  return {
    title: capturing ? "These captures are never deleted" : "With capture on, nothing would delete them",
    body: `${cause} ${outcome} Nothing reclaims that space until a limit is set.`,
    action: `Fill in ${SUGGESTED_CAPTURE_DAYS} days`,
  };
}

export function saveNotice(effective: CaptureRetention): string {
  if (effective.days === null) {
    return "Saving keeps every capture until you delete it by hand.";
  }
  const window = effective.days === 1 ? "a day" : `${effective.days} days`;
  const lead =
    effective.source === "usage"
      ? `Saving follows usage history and keeps ${window} of captures.`
      : `Saving keeps ${window} of captures.`;
  return `${lead} Older captures are deleted at the next clean-up, and that cannot be undone.`;
}
