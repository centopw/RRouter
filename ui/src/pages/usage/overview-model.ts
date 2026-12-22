import type { SubscriptionWindow } from "../../lib/api";
import {
  projectionTick,
  windowPaceStatus,
  type BoardAccount,
  type OperatorBar,
} from "./board-model.ts";
import type { WindowRisk } from "./pace.ts";

const HOUR_S = 3600;
const DAY_S = 86_400;

export type WindowColumnId = "5h" | "daily" | "weekly" | "monthly";

export const WINDOW_COLUMNS: ReadonlyArray<{ id: WindowColumnId; label: string }> = [
  { id: "5h", label: "5h" },
  { id: "daily", label: "Daily" },
  { id: "weekly", label: "Weekly" },
  { id: "monthly", label: "Monthly" },
];

export type WindowCellData = {
  kind: "plan" | "operator";
  percent: number;
  primary: string;
  meta: string;
  tick: number | null;
  notable: { text: string; tone: "neg" | "warn" } | null;
  ariaLabel: string;
  windowId: string;
};

export type BucketedWindows = Record<WindowColumnId, WindowCellData | null>;

export function trackedQuotaAccounts(items: ReadonlyArray<BoardAccount>): BoardAccount[] {
  return items.filter((item) => item.hasLimits);
}

export function classifyWindowColumn(
  window: Pick<SubscriptionWindow, "id" | "label" | "window_seconds">,
): WindowColumnId {
  const secs = window.window_seconds;
  if (secs !== null && secs > 0) {
    if (secs <= 12 * HOUR_S) return "5h";
    if (secs <= 36 * HOUR_S) return "daily";
    if (secs <= 10 * DAY_S) return "weekly";
    return "monthly";
  }
  const text = `${window.id} ${window.label}`.toLowerCase();
  if (/5[\s-]?h|\bhour|session|short/.test(text)) return "5h";
  if (/daily|\bday\b|24h/.test(text)) return "daily";
  if (/week/.test(text)) return "weekly";
  return "monthly";
}

function formatDurationShort(ms: number): string {
  const totalMinutes = Math.max(0, Math.floor(ms / 60_000));
  const days = Math.floor(totalMinutes / (60 * 24));
  const hours = Math.floor((totalMinutes % (60 * 24)) / 60);
  const mins = totalMinutes % 60;
  if (days > 0) return hours > 0 ? `${days}d ${hours}h` : `${days}d`;
  if (hours > 0) return mins > 0 ? `${hours}h ${mins}m` : `${hours}h`;
  return `${Math.max(1, mins)}m`;
}

function shortLeft(resetsAt: number | null, now: number): string {
  if (resetsAt === null) return "";
  const diff = resetsAt * 1000 - now;
  if (diff <= 0) return "resetting";
  return formatDurationShort(diff);
}

function shortWindowName(window: Pick<SubscriptionWindow, "id" | "label" | "window_seconds">): string {
  if (window.window_seconds === 5 * HOUR_S || /^5[\s-]?hour$/i.test(window.label.trim())) {
    return "5-hour";
  }
  return window.label;
}

function planWindowToCell(risk: WindowRisk, now: number): WindowCellData {
  const { window } = risk;
  const used = Math.round(window.used_percent);
  const status = windowPaceStatus(risk, now);
  const left = shortLeft(window.resets_at, now);
  let notable: WindowCellData["notable"] = null;
  if (status.notable) {
    if (status.tone === "neg") {
      notable = { text: "Limit reached", tone: "neg" };
    } else {
      const compactHit = status.text.replace(/^On pace to hit the limit\s*/i, "Hits ");
      notable = { text: compactHit, tone: "warn" };
    }
  }
  return {
    kind: "plan",
    percent: window.used_percent,
    primary: `${used}%`,
    meta: left,
    tick: projectionTick(risk),
    notable,
    ariaLabel: [`${shortWindowName(window)}: ${used}% used`, left, status.text]
      .filter(Boolean)
      .join(", "),
    windowId: window.id,
  };
}

function operatorBarToCell(bar: OperatorBar, now: number): WindowCellData {
  const used = Math.round(bar.percent);
  const left = shortLeft(bar.resets_at, now);
  const notable: WindowCellData["notable"] = bar.exhausted
    ? { text: "Cap reached", tone: "neg" }
    : bar.percent >= 90
      ? { text: "Close to cap", tone: "warn" }
      : null;
  return {
    kind: "operator",
    percent: bar.percent,
    primary: bar.detail,
    meta: `${used}%`,
    tick: null,
    notable,
    ariaLabel: [`${bar.label}: ${bar.detail} (${used}%)`, left].filter(Boolean).join(", "),
    windowId: bar.id,
  };
}

function betterCell(current: WindowCellData | null, candidate: WindowCellData): WindowCellData {
  if (!current) return candidate;
  const currentNeg = current.notable?.tone === "neg" ? 1 : 0;
  const candNeg = candidate.notable?.tone === "neg" ? 1 : 0;
  if (candNeg !== currentNeg) return candNeg > currentNeg ? candidate : current;
  return candidate.percent > current.percent ? candidate : current;
}

export function bucketAccountWindows(account: BoardAccount, now: number): BucketedWindows {
  const buckets: BucketedWindows = {
    "5h": null,
    daily: null,
    weekly: null,
    monthly: null,
  };

  for (const risk of account.windows) {
    const col = classifyWindowColumn(risk.window);
    buckets[col] = betterCell(buckets[col], planWindowToCell(risk, now));
  }

  const quotaCol: WindowColumnId | null = account.quota ? account.quota.window : null;
  if (quotaCol) {
    for (const bar of account.operatorBars) {
      buckets[quotaCol] = betterCell(buckets[quotaCol], operatorBarToCell(bar, now));
    }
  }

  return buckets;
}
