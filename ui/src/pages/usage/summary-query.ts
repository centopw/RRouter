import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { api, type UsageSummaryByConnection } from "../../lib/api";
import { normalizeUnroutedBreakdown, type UnroutedApiBreakdown } from "./unrouted-model";

export type UsageSummaryWithUnrouted = {
  rows: UsageSummaryByConnection[];
  unrouted: UnroutedApiBreakdown | null;
};

export function useUsageSummaryWithUnrouted(hours: number | null) {
  const query = new URLSearchParams({ group_by: "connection" });
  if (hours !== null) query.set("hours", String(hours));
  return useQuery({
    queryKey: ["usage-summary-connection", hours ?? "all", "", "with-unrouted"] as const,
    queryFn: async (): Promise<UsageSummaryWithUnrouted> => {
      const body = await api.get<{ data?: UsageSummaryByConnection[]; unrouted?: unknown }>(
        `/api/usage/summary?${query}`,
      );
      return {
        rows: body?.data ?? [],
        unrouted: normalizeUnroutedBreakdown(body?.unrouted),
      };
    },
    refetchInterval: 15_000,
    placeholderData: keepPreviousData,
  });
}
