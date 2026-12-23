import type { AccountQuotaWindow } from "./api";

export function compact(n: number | null | undefined): string {
  if (n === null || n === undefined) return "—";
  const abs = Math.abs(n);
  if (abs >= 1_000_000_000) return `${scaled(n / 1_000_000_000)}B`;
  if (abs >= 1_000_000) return `${scaled(n / 1_000_000)}M`;
  if (abs >= 1_000) return `${scaled(n / 1_000)}K`;
  return String(n);
}

function scaled(n: number): string {
  const fixed = n >= 100 ? n.toFixed(0) : n >= 10 ? n.toFixed(1) : n.toFixed(2);
  return fixed.replace(/\.0+$/, "").replace(/(\.\d)0$/, "$1");
}

export function ms(n: number | null | undefined): string {
  if (n === null || n === undefined) return "—";
  return n >= 1000 ? `${(n / 1000).toFixed(2)}s` : `${Math.round(n)}ms`;
}

export function pct(n: number): string {
  return `${n.toFixed(1)}%`;
}

const MICROS = 1_000_000;

export function usd(micros: number | null | undefined, opts?: { dash?: boolean }): string {
  if (micros === null || micros === undefined || !Number.isFinite(micros)) {
    return opts?.dash ? "—" : "$0.00";
  }
  if (micros === 0 && opts?.dash) return "—";
  const dollars = micros / MICROS;
  if (Math.abs(dollars) < 0.01) {
    return `$${dollars.toFixed(6).replace(/(\.\d{2}\d*?)0+$/, "$1")}`;
  }
  return `$${dollars.toFixed(4)}`;
}

const USD_DISPLAY = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" });

export function usdDisplay(micros: number | null | undefined, opts?: { dash?: boolean }): string {
  if (micros === null || micros === undefined || !Number.isFinite(micros)) {
    return opts?.dash ? "—" : "$0.00";
  }
  if (micros === 0 && opts?.dash) return "—";
  const dollars = micros / MICROS;
  if (Math.abs(dollars) >= 0.01) {
    return USD_DISPLAY.format(dollars);
  }
  return usd(micros, opts);
}

export function usdInput(micros: number): string {
  if (!(micros > 0)) return "";
  return (micros / MICROS)
    .toFixed(6)
    .replace(/0+$/, "")
    .replace(/\.$/, "");
}

export function parseUsd(value: string): { micros: number } | { problem: string } {
  const text = value.trim();
  if (text === "") return { micros: 0 };
  if (!/^\d*\.?\d*$/.test(text)) {
    return { problem: "enter a non-negative dollar amount, digits only" };
  }
  if (!/^(\d+(\.\d{1,6})?|\.\d{1,6})$/.test(text)) {
    return { problem: "enter a dollar amount with at most 6 decimals" };
  }
  const dollars = Number(text);
  if (!Number.isFinite(dollars)) return { problem: "not a dollar amount" };
  return { micros: Math.round(dollars * MICROS) };
}

export function when(ts: number): string {
  return new Date(ts * 1000).toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function clockTime(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

export function ago(ts: number): string {
  const secs = Math.max(0, Math.floor(Date.now() / 1000 - ts));
  if (secs < 60) return `${secs}s ago`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86400) return `${Math.floor(secs / 3600)}h ago`;
  return `${Math.floor(secs / 86400)}d ago`;
}

export function duration(secs: number): string {
  const s = Number.isFinite(secs) && secs > 0 ? Math.floor(secs) : 0;
  const d = Math.floor(s / 86_400);
  const h = Math.floor((s % 86_400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

export function uptime(secs: number): string {
  return duration(secs);
}

export function splitRef(ref: string): { provider: string | null; id: string } {
  const slash = ref.indexOf("/");
  return slash === -1
    ? { provider: null, id: ref }
    : { provider: ref.slice(0, slash), id: ref.slice(slash + 1) };
}

export const WINDOW_LABEL: Record<AccountQuotaWindow, string> = {
  daily: "daily",
  weekly: "weekly",
  monthly: "monthly",
};

export function until(ts: number | null, nowSec = Math.floor(Date.now() / 1000)): string {
  if (!ts) return "";
  const secs = Math.max(0, ts - nowSec);
  return duration(Math.max(60, secs));
}
