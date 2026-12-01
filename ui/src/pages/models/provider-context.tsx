import { createContext, useContext, type ReactNode } from "react";
import type { ProviderLabelMap } from "./provider-labels";

const EMPTY: ProviderLabelMap = new Map();

/**
 * Provider display/code for every row under the Models table. Board sections, identity
 * cells and chips all read this one map, so a custom provider's name and shorthand cannot
 * drift between the header, the filter and the row.
 */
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
