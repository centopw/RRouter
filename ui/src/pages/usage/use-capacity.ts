import { useMemo } from "react";
import {
  useAccountQuotas, useAccountSubscriptions, useConnections, useIsAdmin, useModelProviders,
} from "../../lib/queries";
import { buildBoardAccounts } from "./board-model";
import { providerCapacity, type CapacityKnowledge } from "./capacity";

export function useCapacity() {
  const isAdmin = useIsAdmin();
  const connections = useConnections();
  const providers = useModelProviders();
  const quotas = useAccountQuotas(isAdmin);
  const subscriptions = useAccountSubscriptions(isAdmin);
  const labels = useMemo(
    () => new Map((providers.data ?? []).map((row) => [row.id, row.display.trim()])),
    [providers.data],
  );
  const now = Math.max(connections.dataUpdatedAt, quotas.dataUpdatedAt, subscriptions.dataUpdatedAt);
  const quotaLoaded = isAdmin && quotas.isSuccess && subscriptions.isSuccess;
  const quotaError = isAdmin && (quotas.isError || subscriptions.isError);
  const capacity = useMemo(
    () =>
      providerCapacity(
        buildBoardAccounts({
          connections: connections.data ?? [],
          subscriptions: subscriptions.data ?? [],
          quotas: quotas.data ?? [],
          summaryRows: [],
          providerDisplayMap: labels,
          isAdmin,
          quotaLoaded,
          quotaError,
          now,
        }),
      ),
    [connections.data, subscriptions.data, quotas.data, labels, isAdmin, quotaLoaded, quotaError, now],
  );
  const knowledge: CapacityKnowledge = !isAdmin
    ? "admin_only"
    : quotaError || connections.isError
      ? "error"
      : quotaLoaded && connections.isSuccess
        ? "ready"
        : "loading";
  return {
    providers: capacity,
    knowledge,
    attention: capacity.filter(({ state }) => state === "out" || state === "low").length,
    now,
  };
}
