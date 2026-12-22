import { createContext } from "react";

export type SectionTab = { to: string; label: string };

export const SectionTabsContext = createContext<{ label: string; tabs: SectionTab[] } | null>(null);
