export const SUGGESTED_CAPTURE_DAYS = 7;

export type CaptureRetentionSource = "own" | "usage";

export type CaptureRetention = {
  days: number | null;
  source: CaptureRetentionSource;
};

export type CaptureRetentionWarning = {
  title: string;
  body: string;
  action: string;
};

export function effectiveCaptureRetention(
  own: number | null | undefined,
  usage: number | null | undefined,
): CaptureRetention {
  if (typeof own === "number") {
    return { days: own > 0 ? own : null, source: "own" };
  }
  const usageDays = typeof usage === "number" ? usage : null;
  return { days: usageDays !== null && usageDays > 0 ? usageDays : null, source: "usage" };
}

export function retentionHeadline(retention: CaptureRetention): string {
  if (retention.days === null) return "Kept with no limit";
  return retention.days === 1 ? "Kept 1 day" : `Kept ${retention.days} days`;
}

export function retentionOrigin(retention: CaptureRetention): string {
  if (retention.source === "own") {
    return retention.days === null
      ? "Your own limit for captured bodies is 0, which means never delete them."
      : "Your own limit for captured bodies, set below. It overrides the usage window.";
  }
  return retention.days === null
    ? "Captured bodies have no limit of their own, and usage history is set to keep everything."
    : `Captured bodies have no limit of their own, so they follow usage history: ${retention.days} ${retention.days === 1 ? "day" : "days"}.`;
}

export function retentionWarning(
  retention: CaptureRetention,
  capturing: boolean,
): CaptureRetentionWarning | null {
  if (retention.days !== null) return null;
  const cause =
    retention.source === "own"
      ? "The limit for captured bodies is 0."
      : "Nothing limits captured bodies, and usage history keeps everything.";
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
  return `${lead} Older captures are deleted at the next daily cleanup, and that cannot be undone.`;
}
