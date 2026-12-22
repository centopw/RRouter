import type { Model } from "../../lib/api.ts";
import { rowIsAvailable, rowIsFree, type UnifiedRow } from "./unified-rows.ts";


export const ALL = "all";

export const SIZES = [25, 50, 100, 200] as const;
export const DEFAULT_SIZE = 50;

export const STATUSES = ["routed", "hidden", "disabled", "unrouted"] as const;
export type StatusKey = (typeof STATUSES)[number];

export const STATUS_LABELS: Record<StatusKey, string> = {
  routed: "Routed",
  hidden: "Hidden",
  disabled: "Disabled",
  unrouted: "Not in preset",
};

export const DEFAULT_STATUSES: readonly StatusKey[] = ["routed"];

export function statusesOf(params: URLSearchParams): Set<StatusKey> {
  const raw = params.get("status");
  if (raw === null) return new Set(DEFAULT_STATUSES);
  if (raw.trim().toLowerCase() === "all") return new Set(STATUSES);
  const chosen = raw
    .split(",")
    .map((value) => value.trim())
    .filter((value): value is StatusKey => (STATUSES as readonly string[]).includes(value));
  return chosen.length > 0 ? new Set(chosen) : new Set(DEFAULT_STATUSES);
}

export function statusParam(chosen: ReadonlySet<StatusKey>): string | null {
  const ordered = STATUSES.filter((status) => chosen.has(status));
  if (ordered.length === STATUSES.length) return STATUSES.join(",");
  if (ordered.length === 1 && ordered[0] === "routed") return null;
  return ordered.length === 0 ? null : ordered.join(",");
}

export function mapLegacyView(params: URLSearchParams): boolean {
  const view = params.get("view");
  let changed = false;
  if (view !== null) {
    if (view === "active") params.delete("status");
    else if (view === "registry") params.set("status", STATUSES.join(","));
    else if (view === "names") params.set("status", "routed,hidden");
    params.delete("view");
    changed = true;
  }
  if (params.has("names")) {
    params.delete("names");
    changed = true;
  }
  for (const key of ["ipage", "dpage"]) {
    if (params.has(key)) {
      params.delete(key);
      changed = true;
    }
  }
  return changed;
}

export function sizeOf(params: URLSearchParams): number {
  const requested = Number(params.get("size") ?? DEFAULT_SIZE);
  return (SIZES as readonly number[]).includes(requested) ? requested : DEFAULT_SIZE;
}

export function pageOf(params: URLSearchParams, key: string, total: number, size: number): number {
  const last = Math.max(1, Math.ceil(total / size));
  return Math.min(Math.max(1, Number(params.get(key) ?? "1") || 1), last);
}

export function presetOptionLabel(name: string, isDefault: boolean): string {
  if (!isDefault) return name;
  return name.trim().toLowerCase() === "default" ? name : `${name} · default`;
}

export function isDefaultStatusSet(statuses: ReadonlySet<StatusKey>): boolean {
  return statuses.size === 1 && statuses.has("routed");
}

export function countActiveFilters({
  provider,
  kind,
  statuses,
  statusAware,
  free,
  reasoning,
  long,
  custom,
}: {
  provider: string;
  kind: string;
  statuses: ReadonlySet<StatusKey>;
  statusAware: boolean;
  free: boolean;
  reasoning: boolean;
  long: boolean;
  custom: boolean;
}): number {
  let count = 0;
  if (provider !== ALL) count += 1;
  if (kind !== "all") count += 1;
  if (statusAware && !isDefaultStatusSet(statuses)) count += 1;
  if (free) count += 1;
  if (reasoning) count += 1;
  if (long) count += 1;
  if (custom) count += 1;
  return count;
}

export type ModelKpiSummary = {
  total: number;
  enabledTotal: number;
  routed: number;
  routedAvailable: number;
  routedUnavailable: number;
  available: number;
  free: number;
  routedFree: number;
  hidden: number;
  unrouted: number;
  disabled: number;
  notRouted: number;
  unavailable: number;
  unavailableStatuses: StatusKey[];
  notRoutedStatuses: StatusKey[];
};

const NOT_ROUTED_ORDER: readonly StatusKey[] = ["hidden", "unrouted", "disabled"];

export function summarizeModelKpis(
  rows: readonly UnifiedRow[],
  modelByRef: ReadonlyMap<string, Model>,
): ModelKpiSummary {
  let routed = 0;
  let routedAvailable = 0;
  let available = 0;
  let free = 0;
  let routedFree = 0;
  let hidden = 0;
  let unrouted = 0;
  let disabled = 0;
  let unavailable = 0;
  const unavailableStatusSet = new Set<StatusKey>();

  for (const row of rows) {
    const isAvail = rowIsAvailable(row, modelByRef);
    const isFreeRow = rowIsFree(row, modelByRef);

    if (row.status === "routed") {
      routed += 1;
      if (isAvail) routedAvailable += 1;
      if (isFreeRow) routedFree += 1;
    } else if (row.status === "hidden") {
      hidden += 1;
    } else if (row.status === "unrouted") {
      unrouted += 1;
    } else if (row.status === "disabled") {
      disabled += 1;
    }

    if (isAvail) {
      available += 1;
    } else if (row.status !== "disabled") {
      unavailable += 1;
      if (row.status !== "catalog") {
        unavailableStatusSet.add(row.status);
      }
    }

    if (isFreeRow) free += 1;
  }

  const notRoutedCounts: Record<StatusKey, number> = {
    routed,
    hidden,
    unrouted,
    disabled,
  };

  return {
    total: rows.length,
    enabledTotal: rows.length - disabled,
    routed,
    routedAvailable,
    routedUnavailable: routed - routedAvailable,
    available,
    free,
    routedFree,
    hidden,
    unrouted,
    disabled,
    notRouted: hidden + unrouted + disabled,
    unavailable,
    unavailableStatuses: STATUSES.filter((status) => unavailableStatusSet.has(status)),
    notRoutedStatuses: NOT_ROUTED_ORDER.filter((status) => notRoutedCounts[status] > 0),
  };
}
