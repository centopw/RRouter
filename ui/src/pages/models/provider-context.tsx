import { createContext, useContext, type ReactNode } from "react";
import type { ProviderLabelMap } from "../../lib/provider-labels";

const EMPTY: ProviderLabelMap = new Map();

const ProviderLabelContext = createContext<ProviderLabelMap>(EMPTY);

export function ProviderLabelProvider({
  labels,
  children,
}: {
  labels?: ProviderLabelMap;
  children: ReactNode;
}) {
  return (
    <ProviderLabelContext.Provider value={labels ?? EMPTY}>
      {children}
    </ProviderLabelContext.Provider>
  );
}

export function useProviderLabels(): ProviderLabelMap {
  return useContext(ProviderLabelContext);
}
