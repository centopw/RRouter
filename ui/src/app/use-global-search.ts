import { createElement, useMemo, type ReactNode } from "react";
import { GraphIcon, KeyIcon, PlugsIcon, PlusIcon, PulseIcon } from "@phosphor-icons/react";
import { useFeatureFlag } from "../lib/flags";
import { useConnections, useKeys, useModels } from "../lib/queries";
import { paletteDestinations, type Navigation } from "./navigation";
import {
  buildGlobalSearchResults,
  type GlobalSearchItem,
  type SearchIconKind,
} from "./global-search";

export type GlobalSearchEntry = {
  id: string;
  section: string;
  label: string;
  hint?: string;
  icon?: ReactNode;
  monoLabel?: boolean;
  monoHint?: boolean;
  run: () => void;
};

export type GlobalSearchResultSection = {
  title: string;
  items: GlobalSearchEntry[];
};

const ICON_BY_KIND: Record<SearchIconKind, typeof PlusIcon> = {
  plus: PlusIcon,
  plugs: PlugsIcon,
  graph: GraphIcon,
  key: KeyIcon,
  pulse: PulseIcon,
};

function iconFor(item: GlobalSearchItem): ReactNode {
  if (item.pageIcon) {
    return createElement(item.pageIcon, { size: 17, weight: "regular", "aria-hidden": true });
  }
  if (item.iconKind) {
    return createElement(ICON_BY_KIND[item.iconKind], { size: 17, weight: "regular", "aria-hidden": true });
  }
  return undefined;
}

export function useGlobalSearch({
  query,
  open,
  groups,
  isAdmin,
  onNavigate,
}: {
  query: string;
  open: boolean;
  groups: Navigation;
  isAdmin: boolean;
  onNavigate: (path: string) => void;
}): { sections: GlobalSearchResultSection[]; all: GlobalSearchEntry[] } {
  const trimmed = query.trim();
  const hasQuery = open && trimmed.length > 0;
  const destinations = useMemo(() => paletteDestinations(groups), [groups]);
  const showQuickActions = useFeatureFlag("commandPaletteActions");
  const models = useModels(hasQuery);
  const connections = useConnections(hasQuery);
  const keys = useKeys(hasQuery && isAdmin);

  return useMemo(() => {
    const built = buildGlobalSearchResults({
      query,
      destinations,
      models: models.data ?? [],
      connections: connections.data ?? [],
      keys: keys.data ?? [],
      isAdmin,
      showQuickActions,
    });
    const sections: GlobalSearchResultSection[] = built.sections.map((section) => ({
      title: section.title,
      items: section.items.map((item) => ({
        id: item.id,
        section: item.section,
        label: item.label,
        hint: item.hint,
        icon: iconFor(item),
        monoLabel: item.monoLabel,
        monoHint: item.monoHint,
        run: () => onNavigate(item.path),
      })),
    }));
    return { sections, all: sections.flatMap((section) => section.items) };
  }, [query, destinations, models.data, connections.data, keys.data, isAdmin, showQuickActions, onNavigate]);
}
