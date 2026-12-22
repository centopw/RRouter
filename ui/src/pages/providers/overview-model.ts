import type { UsageModelBucket } from "../../lib/api";
import {
  providerNames, shortLabel, type CapacityState, type ProviderCapacity,
} from "../usage/capacity.ts";
import type { ProviderGroup } from "./types.ts";

export type ProviderFilter = "all" | "attention" | "off";

export type ProviderEntry = {
  key: string;
  provider: string;
  label: string;
  state: CapacityState;
  requests: number;
  daily: number[];
  accounts: number;
  limited: number;
  group: ProviderGroup;
};

const GROUP_STATE: Record<ProviderGroup["state"], CapacityState> = {
  healthy: "ok",
  degraded: "ok",
  down: "out",
  disabled: "off",
};
const URGENCY: Record<CapacityState, number> = { out: 0, low: 1, ok: 2, off: 3 };

export function providerEntries(
  groups: ProviderGroup[],
  capacity: ProviderCapacity[],
  buckets: ReadonlyArray<UsageModelBucket>,
  days: number[],
): ProviderEntry[] {
  const capacityOf = new Map(capacity.map((row) => [row.provider, row]));
  return groups
    .map((group) => {
      const provider = group.provider ?? "";
      const known = group.legacyCustom ? undefined : capacityOf.get(provider);
      const rows = group.legacyCustom ? [] : buckets.filter((row) => row.provider === provider);
      const daily = days.map((day) => rows.reduce((sum, row) => (row.start === day ? sum + row.requests : sum), 0));
      return {
        key: group.key,
        provider,
        label: shortLabel(group.label),
        state: known?.state ?? GROUP_STATE[group.state],
        requests: daily.reduce((sum, value) => sum + value, 0),
        daily,
        accounts: group.connections.length,
        limited: known?.limited.length ?? 0,
        group,
      };
    })
    .sort((a, b) => URGENCY[a.state] - URGENCY[b.state] || b.requests - a.requests || a.label.localeCompare(b.label));
}

export function filterEntries(entries: ProviderEntry[], filter: ProviderFilter, query: string): ProviderEntry[] {
  const needle = query.trim().toLowerCase();
  return entries.filter((entry) => {
    if (filter === "attention" && entry.state !== "low" && entry.state !== "out") return false;
    if (filter === "off" && entry.state !== "off") return false;
    if (needle === "") return true;
    return [
      entry.group.label,
      entry.provider,
      entry.group.code,
      ...entry.group.connections.flatMap(({ id, name, email, base_url_override }) => [id, name, email, base_url_override]),
    ].some((value) => value?.toLowerCase().includes(needle));
  });
}

export function providersHeadline(entries: ProviderEntry[]): {
  tone: "mint" | "amber" | "coral";
  title: string;
  detail: string;
} {
  const out = entries.filter((entry) => entry.state === "out");
  const low = entries.filter((entry) => entry.state === "low");
  const troubled = [...out, ...low];
  if (troubled.length > 0) {
    return {
      tone: out.length > 0 ? "coral" : "amber",
      title: `${providerNames(troubled)} need${troubled.length > 1 ? "" : "s"} attention`,
      detail:
        out.length > 0
          ? `${providerNames(out)} cannot take requests right now.`
          : "Every account there is close to its limit or will hit it before it resets.",
    };
  }
  const ready = entries.filter((entry) => entry.state === "ok").length;
  return {
    tone: "mint",
    title: `${ready} provider${ready === 1 ? "" : "s"} ready`,
    detail: "Thicker lines carry more of this week's requests.",
  };
}

export const MAX_FAN = 12;

export function fanEntries(entries: ProviderEntry[]): ProviderEntry[] {
  const important = [...entries].sort(
    (a, b) =>
      Number(b.state === "out" || b.state === "low") - Number(a.state === "out" || a.state === "low") ||
      b.requests - a.requests,
  );
  return important.slice(0, MAX_FAN).sort((a, b) => a.label.localeCompare(b.label));
}
