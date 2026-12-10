import type { AccountSubscription, SubscriptionWindow } from "../../lib/api";

export type PaceState = "ok" | "on_pace_to_hit" | "exhausted" | "unknown";

export type PaceInput = {
  used_percent: number;
  window_seconds: number | null;
  resets_at: number | null;
  now: number;
};

export type Pace = {
  startMs: number | null;
  paceDaily: number | null;
  projectedAtReset: number | null;
  limitHitAt: number | null;
  state: PaceState;
  approximate: boolean;
};

const DAY_MS = 86_400_000;
const HARD_CODED_MONTH_SECONDS = 30 * 24 * 3600;
const MIN_ELAPSED_SHARE = 0.05;

const UNKNOWN: Pace = {
  startMs: null,
  paceDaily: null,
  projectedAtReset: null,
  limitHitAt: null,
  state: "unknown",
  approximate: false,
};

export function pace({ used_percent, window_seconds, resets_at, now }: PaceInput): Pace {
  const used = Number.isFinite(used_percent) ? Math.max(0, used_percent) : 0;
  const hasWindow = window_seconds !== null && window_seconds > 0 && resets_at !== null;
  const approximate = window_seconds === HARD_CODED_MONTH_SECONDS;
  const windowMs = hasWindow ? window_seconds * 1000 : 0;
  const resetMs = hasWindow ? resets_at * 1000 : 0;
  const startMs = hasWindow ? resetMs - windowMs : null;

  if (resets_at !== null && now >= resets_at * 1000) return { ...UNKNOWN, approximate };

  if (used >= 100) {
    const elapsed = startMs === null ? 0 : now - startMs;
    return {
      startMs,
      paceDaily: elapsed > 0 ? (used / elapsed) * DAY_MS : null,
      projectedAtReset: null,
      limitHitAt: now,
      state: "exhausted",
      approximate,
    };
  }

  if (startMs === null) return { ...UNKNOWN, approximate };

  const elapsed = now - startMs;
  if (elapsed <= 0 || elapsed < windowMs * MIN_ELAPSED_SHARE) {
    return { ...UNKNOWN, startMs, approximate };
  }

  const ratePerMs = used / elapsed;
  const projectedAtReset = ratePerMs * windowMs;
  let limitHitAt: number | null = null;
  if (ratePerMs > 0) {
    const hit = now + (100 - used) / ratePerMs;
    if (hit < resetMs) limitHitAt = hit;
  }
  return {
    startMs,
    paceDaily: ratePerMs * DAY_MS,
    projectedAtReset,
    limitHitAt,
    state: limitHitAt === null ? "ok" : "on_pace_to_hit",
    approximate,
  };
}

export type WindowRisk = { window: SubscriptionWindow; pace: Pace };

export type AccountRisk = {
  account: AccountSubscription;
  windows: WindowRisk[];
  worst: WindowRisk;
};

export function windowRisk(window: SubscriptionWindow, now: number): WindowRisk {
  return {
    window,
    pace: pace({
      used_percent: window.used_percent,
      window_seconds: window.window_seconds,
      resets_at: window.resets_at,
      now,
    }),
  };
}

export function compareRisk(a: WindowRisk, b: WindowRisk): number {
  const hitA = a.pace.limitHitAt ?? Number.POSITIVE_INFINITY;
  const hitB = b.pace.limitHitAt ?? Number.POSITIVE_INFINITY;
  if (hitA !== hitB) return hitA < hitB ? -1 : 1;
  return b.window.used_percent - a.window.used_percent;
}

export function accountRisk(account: AccountSubscription, now: number): AccountRisk | null {
  if (account.windows.length === 0) return null;
  const windows = account.windows.map((window) => windowRisk(window, now)).sort(compareRisk);
  return { account, windows, worst: windows[0]! };
}

export function rankAccounts(accounts: AccountSubscription[], now: number): AccountRisk[] {
  return accounts
    .map((account) => accountRisk(account, now))
    .filter((risk): risk is AccountRisk => risk !== null)
    .sort((a, b) => compareRisk(a.worst, b.worst));
}

export function isAlarming(state: PaceState): boolean {
  return state === "on_pace_to_hit" || state === "exhausted";
}
