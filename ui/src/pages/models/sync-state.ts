import type { ModelProvider } from "../../lib/api";

export type SyncStatusPayload = {
  ok: boolean;
  models: number;
  providers: number;
  synced_at: number;
  interval_secs: number;
};

export type FetchedProviderSummary = {
  provider: string;
  status: number;
  count: number;
  added: number;
};

export type FetchAllSummary = {
  fetched: FetchedProviderSummary[];
  total_models: number;
  providers_fetched: number;
  errors: Array<{ provider: string; error: string }>;
};

export type FetchedOne = FetchedProviderSummary & { data: string[] };

export const SYNC_STATUS_KEY = ["models", "sync-status"] as const;

export function elapsedLabel(seconds: number): string {
  const safe = Math.max(0, Math.floor(seconds));
  if (safe < 45) return "just now";
  const minutes = Math.floor(safe / 60);
  if (minutes < 60) return `${Math.max(1, minutes)}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.floor(hours / 24)}d ago`;
}

export function cadenceLabel(intervalSecs: number): string {
  if (!Number.isFinite(intervalSecs) || intervalSecs <= 0) return "auto off";
  if (intervalSecs % 3600 === 0) return `auto ${intervalSecs / 3600}h`;
  if (intervalSecs % 60 === 0) return `auto ${intervalSecs / 60}m`;
  return `auto ${Math.round(intervalSecs)}s`;
}

export function syncPill(
  status: SyncStatusPayload | undefined,
  nowSeconds: number,
): string | null {
  if (!status) return null;
  const synced =
    status.synced_at > 0
      ? `Synced ${elapsedLabel(nowSeconds - status.synced_at)}`
      : "Never synced";
  return `${synced} · ${cadenceLabel(status.interval_secs)}`;
}

export function listableProviders(
  providers: ModelProvider[],
): Array<{ id: string; display: string }> {
  return providers
    .filter((provider) => provider.has_connection && provider.listed)
    .map((provider) => ({ id: provider.id, display: provider.display }))
    .sort((a, b) => a.display.localeCompare(b.display) || a.id.localeCompare(b.id));
}

export function fetchAllToast(summary: FetchAllSummary): {
  tone: "success" | "error";
  title: string;
  detail: string;
} {
  const providers = `${summary.providers_fetched} provider${summary.providers_fetched === 1 ? "" : "s"}`;
  const failed = summary.errors.length;
  if (summary.providers_fetched === 0) {
    return {
      tone: "error",
      title: failed > 0 ? "No provider answered" : "No listable providers connected",
      detail:
        failed > 0
          ? summary.errors.map((error) => `${error.provider}: ${error.error}`).join(" · ")
          : "Connect a provider that exposes a model list, then fetch again.",
    };
  }
  return {
    tone: failed > 0 ? "error" : "success",
    title: `Fetched ${summary.total_models.toLocaleString()} models`,
    detail:
      failed > 0
        ? `${providers} refreshed · ${failed} failed: ${summary.errors
            .map((error) => error.provider)
            .join(", ")}`
        : `${providers} refreshed`,
  };
}

export function fetchOneToast(result: FetchedOne): { title: string; detail: string } {
  return {
    title: `${result.added.toLocaleString()} new model${result.added === 1 ? "" : "s"} from ${result.provider}`,
    detail: `${result.count.toLocaleString()} listed upstream`,
  };
}
