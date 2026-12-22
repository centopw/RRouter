import type { BoardAccount } from "./board-model.ts";

export type CapacityState = "ok" | "low" | "out" | "off";

export type ProviderCapacity = {
  provider: string;
  label: string;
  state: CapacityState;
  accounts: BoardAccount[];
  limited: BoardAccount[];
};

export function shortLabel(label: string): string {
  return label.replace(/\s*\([^)]*\)$/, "");
}

function cannotServe(account: BoardAccount): boolean {
  return account.status === "exhausted" || account.refusal !== null || account.backoffLevel > 0;
}

function capacityState(accounts: BoardAccount[]): CapacityState {
  const active = accounts.filter((account) => account.isActive);
  if (active.length === 0) return "off";
  const serving = active.filter((account) => !cannotServe(account));
  if (serving.length === 0) return "out";
  if (serving.every((account) => account.isAtRisk)) return "low";
  return "ok";
}

const URGENCY: Record<CapacityState, number> = { out: 0, low: 1, ok: 2, off: 3 };

export function providerCapacity(accounts: readonly BoardAccount[]): ProviderCapacity[] {
  const groups = new Map<string, BoardAccount[]>();
  for (const account of accounts) {
    if (account.connectionId === null) continue;
    const members = groups.get(account.provider);
    if (members) members.push(account);
    else groups.set(account.provider, [account]);
  }
  return [...groups]
    .map(([provider, members]) => ({
      provider,
      label: shortLabel(members[0]!.providerLabel),
      state: capacityState(members),
      accounts: members,
      limited: members.filter((account) => account.isActive && account.hasLimits),
    }))
    .sort((a, b) => URGENCY[a.state] - URGENCY[b.state] || b.limited.length - a.limited.length || a.label.localeCompare(b.label));
}

export function limitLeft(account: BoardAccount): number {
  if (account.status === "exhausted") return 0;
  const used = Math.max(
    account.worstWindow?.window.used_percent ?? 0,
    ...account.operatorBars.map((bar) => bar.percent),
  );
  return Math.round(Math.max(0, 100 - used));
}

export function limitResetAt(account: BoardAccount): number | null {
  const resets =
    account.worstWindow?.window.resets_at ??
    [...account.operatorBars].sort((a, b) => b.percent - a.percent)[0]?.resets_at ??
    null;
  return resets === null ? null : resets * 1000;
}

export function timeSpan(ms: number): string {
  const hours = ms / 3_600_000;
  if (hours < 1) return "under an hour";
  const [value, unit] = hours < 48 ? [Math.round(hours), "hour"] : [Math.round(hours / 24), "day"];
  return `${value} ${unit}${value === 1 ? "" : "s"}`;
}

export function providerNames(providers: ReadonlyArray<{ label: string }>): string {
  if (providers.length > 2) return `${providers.length} providers`;
  return providers.map((provider) => provider.label).join(" and ");
}

export type CapacityKnowledge = "ready" | "loading" | "error" | "admin_only";

export type CapacityHeadline = { tone: "mint" | "amber" | "coral" | "cyan"; title: string; detail: string };

const UNKNOWN: Record<Exclude<CapacityKnowledge, "ready">, CapacityHeadline> = {
  loading: { tone: "cyan", title: "Checking every account", detail: "Reading the limits of each connected account." },
  error: { tone: "cyan", title: "Account limits did not load", detail: "Requests still go through. Only the limits are missing here." },
  admin_only: { tone: "cyan", title: "Your gateway is running", detail: "Account limits are visible to admins." },
};

export function capacityHeadline(
  providers: ProviderCapacity[],
  knowledge: CapacityKnowledge,
  now: number,
): CapacityHeadline {
  if (knowledge !== "ready") return UNKNOWN[knowledge];
  if (!providers.some((provider) => provider.state !== "off")) {
    return { tone: "cyan", title: "Connect your first provider", detail: "Requests need at least one active account." };
  }
  const out = providers.filter((provider) => provider.state === "out");
  const low = providers.filter((provider) => provider.state === "low");
  if (out.length > 0) {
    const spent = out.every(({ accounts }) => accounts.every((account) => !account.isActive || account.status === "exhausted"));
    return {
      tone: "coral",
      title: spent
        ? `${providerNames(out)} ${out.length > 1 ? "have" : "has"} no capacity left`
        : `${providerNames(out)} cannot take requests`,
      detail: low.length > 0 ? `${providerNames(low)} will run out next.` : "Requests there will fail or move to another provider.",
    };
  }
  if (low.length > 0) {
    const hits = low.flatMap((provider) => provider.limited.map((account) => account.earliestHitAt));
    const lasts = hits.every((hit) => hit !== null) ? Math.max(...hits) - now : null;
    return {
      tone: "amber",
      title: `${providerNames(low)} will run out soon`,
      detail:
        low.length === 1 && lasts !== null
          ? `${lasts < 3_600_000 ? "Under an hour" : `About ${timeSpan(lasts)}`} left at this pace, and the limit resets later.`
          : "Every account there is close to its limit or on course to hit it before it resets.",
    };
  }
  const running = providers
    .flatMap((provider) => provider.limited)
    .filter((account) => account.earliestHitAt !== null)
    .sort((a, b) => a.earliestHitAt! - b.earliestHitAt!);
  const title = providers.length === 1 ? `${providers[0]!.label} has room` : "Every provider has room";
  if (running.length === 0) return { tone: "mint", title, detail: "No account is on course to hit its limit." };
  if (running.length === 1) {
    return {
      tone: "mint",
      title,
      detail: `One ${shortLabel(running[0]!.providerLabel)} account runs out in ${timeSpan(running[0]!.earliestHitAt! - now)}. Others can take over.`,
    };
  }
  return { tone: "mint", title, detail: `${running.length} accounts will run out, and others can take over.` };
}

export function nextToRunOut(providers: ProviderCapacity[]): BoardAccount[] {
  return providers
    .flatMap((provider) => provider.limited)
    .sort(
      (a, b) =>
        Number(b.status === "exhausted") - Number(a.status === "exhausted") ||
        (a.earliestHitAt ?? Number.MAX_SAFE_INTEGER) - (b.earliestHitAt ?? Number.MAX_SAFE_INTEGER) ||
        limitLeft(a) - limitLeft(b),
    );
}
