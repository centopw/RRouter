import {
  defaultGroupFor,
  ROUTING_GROUP,
  WORKSPACE_GROUP,
  type Navigation,
  type NavigationGroup,
  type NavigationLeaf,
} from "./navigation";

export const SIDEBAR_PREFS_KEY = "rrouter:sidebar-prefs";

const RENAMED_GROUPS: Record<string, string> = { "Routing & Capabilities": ROUTING_GROUP };

export const PINNED_PREFIX = "/settings";

export type SidebarPrefs = {
  groups: Record<string, string[]>;
  hidden: string[];
};

export type SidebarResolution = {
  groups: Navigation;
  hidden: NavigationLeaf[];
};

type StorageLike = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export function emptySidebarPrefs(): SidebarPrefs {
  return { groups: {}, hidden: [] };
}

function isPrefix(value: unknown): value is string {
  return typeof value === "string" && value.startsWith("/");
}

function prefixList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const list: string[] = [];
  for (const entry of value) {
    if (!isPrefix(entry) || seen.has(entry)) continue;
    seen.add(entry);
    list.push(entry);
  }
  return list;
}

function editable(prefixes: string[]): string[] {
  return prefixes.filter((prefix) => prefix !== PINNED_PREFIX);
}

function hasAnyGroupEntries(groups: Record<string, string[]>): boolean {
  return Object.values(groups).some((list) => list.length > 0);
}

export function normalizeSidebarPrefs(value: unknown): SidebarPrefs {
  if (!value || typeof value !== "object") return emptySidebarPrefs();
  const record = value as Record<string, unknown>;
  const hidden = editable(prefixList(record.hidden));

  if (record.groups && typeof record.groups === "object" && !Array.isArray(record.groups)) {
    const groups: Record<string, string[]> = {};
    for (const [label, list] of Object.entries(record.groups as Record<string, unknown>)) {
      const cleaned = editable(prefixList(list));
      if (cleaned.length > 0) groups[RENAMED_GROUPS[label] ?? label] = cleaned;
    }
    return { groups, hidden };
  }

  const groups: Record<string, string[]> = {};
  const seen = new Set<string>();
  const workspace = editable(prefixList(record.workspace));
  if (workspace.length > 0) {
    groups[WORKSPACE_GROUP] = workspace;
    for (const prefix of workspace) seen.add(prefix);
  }
  const more = editable(prefixList(record.more));
  for (const prefix of more) {
    if (seen.has(prefix)) continue;
    seen.add(prefix);
    const target = defaultGroupFor(prefix);
    const groupLabel = target === WORKSPACE_GROUP ? ROUTING_GROUP : target;
    const list = groups[groupLabel] ?? [];
    list.push(prefix);
    groups[groupLabel] = list;
  }
  return { groups, hidden };
}

function storageFor(storage?: StorageLike): StorageLike | undefined {
  if (storage) return storage;
  return typeof globalThis.localStorage === "undefined" ? undefined : globalThis.localStorage;
}

export function loadSidebarPrefs(storage?: StorageLike): SidebarPrefs {
  try {
    const raw = storageFor(storage)?.getItem(SIDEBAR_PREFS_KEY);
    if (!raw) return emptySidebarPrefs();
    return normalizeSidebarPrefs(JSON.parse(raw));
  } catch {
    return emptySidebarPrefs();
  }
}

export function saveSidebarPrefs(prefs: SidebarPrefs, storage?: StorageLike): SidebarPrefs {
  const normalized = normalizeSidebarPrefs(prefs);
  const store = storageFor(storage);
  if (!store) return normalized;
  try {
    if (!hasAnyGroupEntries(normalized.groups) && !normalized.hidden.length) {
      store.removeItem(SIDEBAR_PREFS_KEY);
    } else {
      store.setItem(SIDEBAR_PREFS_KEY, JSON.stringify(normalized));
    }
  } catch {
    return normalized;
  }
  return normalized;
}

export function resetSidebarPrefs(storage?: StorageLike): SidebarPrefs {
  try {
    storageFor(storage)?.removeItem(SIDEBAR_PREFS_KEY);
  } catch {
    return emptySidebarPrefs();
  }
  return emptySidebarPrefs();
}

export function applySidebarPrefs(groups: Navigation, prefs: SidebarPrefs): SidebarResolution {
  const permitted = new Map<string, NavigationLeaf>();
  const defaultGroup = new Map<string, string>();
  const iconByGroup = new Map<string, NavigationGroup["icon"]>();
  for (const group of groups) {
    iconByGroup.set(group.label, group.icon);
    for (const leaf of group.leaves) {
      if (!permitted.has(leaf.prefix)) {
        permitted.set(leaf.prefix, leaf);
        defaultGroup.set(leaf.prefix, group.label);
      }
    }
  }

  const workspaceLabel = groups.find((group) => group.label === WORKSPACE_GROUP)?.label ?? groups[0]?.label ?? WORKSPACE_GROUP;
  const groupOrder = groups.map((group) => group.label);
  const buckets = new Map<string, string[]>(groupOrder.map((label) => [label, []]));

  const hiddenPrefixes = new Set<string>();
  for (const prefix of prefs.hidden) {
    if (permitted.has(prefix) && prefix !== PINNED_PREFIX) hiddenPrefixes.add(prefix);
  }

  const seen = new Set<string>();
  const take = (source: string[]): string[] => {
    const kept: string[] = [];
    for (const prefix of source) {
      if (!permitted.has(prefix) || seen.has(prefix)) continue;
      seen.add(prefix);
      if (!hiddenPrefixes.has(prefix)) kept.push(prefix);
    }
    return kept;
  };

  const savedWorkspace = prefs.groups[workspaceLabel] ?? [];
  const defaultWorkspace = (groups.find((group) => group.label === workspaceLabel)?.leaves ?? []).map((leaf) => leaf.prefix);
  buckets.set(workspaceLabel, take(savedWorkspace.length > 0 ? savedWorkspace : defaultWorkspace));

  for (const label of groupOrder) {
    if (label === workspaceLabel) continue;
    const saved = prefs.groups[label] ?? [];
    if (saved.length > 0) {
      buckets.set(label, take(saved));
    }
  }

  for (const [prefix] of permitted) {
    if (seen.has(prefix) || hiddenPrefixes.has(prefix)) continue;
    seen.add(prefix);
    const targetLabel = defaultGroup.get(prefix) ?? workspaceLabel;
    const list = buckets.get(targetLabel);
    if (list) list.push(prefix);
    else buckets.set(targetLabel, [prefix]);
  }

  const workspaceList = buckets.get(workspaceLabel) ?? [];
  if (workspaceList.length === 0) {
    let rescued: string | undefined;
    for (const label of groupOrder) {
      if (label === workspaceLabel) continue;
      const list = buckets.get(label);
      if (list && list.length > 0) {
        const candidate = list.find((prefix) => prefix !== PINNED_PREFIX);
        if (candidate) {
          list.splice(list.indexOf(candidate), 1);
          rescued = candidate;
          break;
        }
      }
    }
    if (!rescued) {
      for (const prefix of permitted.keys()) {
        if (!hiddenPrefixes.has(prefix) || prefix === PINNED_PREFIX) continue;
        hiddenPrefixes.delete(prefix);
        rescued = prefix;
        break;
      }
    }
    if (rescued) workspaceList.push(rescued);
    buckets.set(workspaceLabel, workspaceList);
  }

  const result: Navigation = [];
  for (const label of groupOrder) {
    const prefixes = buckets.get(label) ?? [];
    if (prefixes.length === 0) continue;
    result.push({
      label,
      icon: iconByGroup.get(label),
      leaves: prefixes.map((prefix) => permitted.get(prefix)!).filter(Boolean),
    });
  }

  const visible = new Set(result.flatMap((group) => group.leaves.map((leaf) => leaf.prefix)));
  const hidden = [...permitted.keys()]
    .filter((prefix) => hiddenPrefixes.has(prefix) && !visible.has(prefix))
    .map((prefix) => permitted.get(prefix)!);

  return { groups: result, hidden };
}

export function sidebarPrefsFrom(groups: Navigation, hidden: NavigationLeaf[]): SidebarPrefs {
  const mapped: Record<string, string[]> = {};
  for (const group of groups) {
    const prefixes = editable(group.leaves.map((leaf) => leaf.prefix));
    if (prefixes.length > 0) mapped[group.label] = prefixes;
  }
  return {
    groups: mapped,
    hidden: editable(hidden.map((leaf) => leaf.prefix)),
  };
}

export function moveSidebarItem(
  prefs: SidebarPrefs,
  moved: string,
  target: string,
  groupLabels: ReadonlyArray<string>,
): SidebarPrefs {
  if (moved === target) return prefs;
  const from = groupLabels.find((label) => (prefs.groups[label] ?? []).includes(moved));
  const to = groupLabels.find((label) => (prefs.groups[label] ?? []).includes(target));
  if (!from || !to) return prefs;

  const sourceList = prefs.groups[from] ?? [];
  if (from === to) {
    const fromIndex = sourceList.indexOf(moved);
    const toIndex = sourceList.indexOf(target);
    if (fromIndex < 0 || toIndex < 0) return prefs;
    const reordered = [...sourceList];
    reordered.splice(toIndex, 0, ...reordered.splice(fromIndex, 1));
    return {
      ...prefs,
      groups: { ...prefs.groups, [from]: reordered },
    };
  }

  if (from === WORKSPACE_GROUP && sourceList.length <= 1) return prefs;
  const nextSource = sourceList.filter((item) => item !== moved);
  const nextDestination = (prefs.groups[to] ?? []).filter((item) => item !== moved);
  const insertAt = nextDestination.indexOf(target);
  nextDestination.splice(insertAt < 0 ? nextDestination.length : insertAt, 0, moved);

  const nextGroups: Record<string, string[]> = { ...prefs.groups, [to]: nextDestination };
  if (nextSource.length > 0) nextGroups[from] = nextSource;
  else delete nextGroups[from];

  return { ...prefs, groups: nextGroups };
}

export function pinnedLeaf(groups: Navigation): NavigationLeaf | undefined {
  for (const group of groups) {
    const leaf = group.leaves.find((candidate) => candidate.prefix === PINNED_PREFIX);
    if (leaf) return leaf;
  }
  return undefined;
}

export function withoutPinned(groups: Navigation): Navigation {
  return groups
    .map((group) => ({
      label: group.label,
      icon: group.icon,
      leaves: group.leaves.filter((leaf) => leaf.prefix !== PINNED_PREFIX),
    }))
    .filter((group) => group.leaves.length > 0);
}
