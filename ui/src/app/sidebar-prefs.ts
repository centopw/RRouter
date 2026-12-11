import { MORE_GROUP, WORKSPACE_GROUP, type Navigation, type NavigationGroup, type NavigationLeaf } from "./navigation";

export const SIDEBAR_PREFS_KEY = "rrouter:sidebar-prefs";

export const PINNED_PREFIX = "/settings";

export type SidebarPrefs = {
  workspace: string[];
  more: string[];
  hidden: string[];
};

export type SidebarResolution = {
  groups: Navigation;
  hidden: NavigationLeaf[];
};

type StorageLike = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export function emptySidebarPrefs(): SidebarPrefs {
  return { workspace: [], more: [], hidden: [] };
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

export function normalizeSidebarPrefs(value: unknown): SidebarPrefs {
  if (!value || typeof value !== "object") return emptySidebarPrefs();
  const record = value as Record<string, unknown>;
  return {
    workspace: editable(prefixList(record.workspace)),
    more: editable(prefixList(record.more)),
    hidden: editable(prefixList(record.hidden)),
  };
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
    if (!normalized.workspace.length && !normalized.more.length && !normalized.hidden.length) {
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
  for (const group of groups) {
    for (const leaf of group.leaves) {
      if (!permitted.has(leaf.prefix)) permitted.set(leaf.prefix, leaf);
    }
  }

  const workspaceGroup = groups.find((group) => group.label === WORKSPACE_GROUP) ?? groups[0];
  const moreGroup = groups.find((group) => group.label === MORE_GROUP);

  const take = (source: string[], seen: Set<string>): string[] => {
    const kept: string[] = [];
    for (const prefix of source) {
      if (!permitted.has(prefix) || seen.has(prefix)) continue;
      seen.add(prefix);
      kept.push(prefix);
    }
    return kept;
  };

  const hiddenPrefixes = new Set<string>();
  for (const prefix of take(prefs.hidden, new Set<string>())) {
    if (prefix !== PINNED_PREFIX) hiddenPrefixes.add(prefix);
  }

  const seen = new Set<string>();
  const workspace = take(prefs.workspace.length ? prefs.workspace : (workspaceGroup?.leaves ?? []).map((leaf) => leaf.prefix), seen)
    .filter((prefix) => !hiddenPrefixes.has(prefix));
  const more = take(prefs.more, seen).filter((prefix) => !hiddenPrefixes.has(prefix));

  for (const prefix of permitted.keys()) {
    if (seen.has(prefix) || hiddenPrefixes.has(prefix)) continue;
    seen.add(prefix);
    more.push(prefix);
  }

  const salvage = (): string | undefined => {
    const fromMore = more.shift();
    if (fromMore) return fromMore;
    for (const prefix of permitted.keys()) {
      if (!hiddenPrefixes.has(prefix)) continue;
      hiddenPrefixes.delete(prefix);
      return prefix;
    }
    return undefined;
  };

  if (workspace.length === 0) {
    const rescued = salvage();
    if (rescued) workspace.push(rescued);
  }

  const build = (label: string, prefixes: string[]): NavigationGroup => ({
    label,
    leaves: prefixes.map((prefix) => permitted.get(prefix)!).filter(Boolean),
  });

  const result: Navigation = [];
  const workspaceLabel = workspaceGroup?.label ?? WORKSPACE_GROUP;
  if (workspace.length) result.push(build(workspaceLabel, workspace));
  if (more.length) result.push(build(moreGroup?.label ?? MORE_GROUP, more));

  const hidden = [...permitted.keys()].filter((prefix) => !seen.has(prefix) || hiddenPrefixes.has(prefix)).map((prefix) => permitted.get(prefix)!);
  const visible = new Set(result.flatMap((group) => group.leaves.map((leaf) => leaf.prefix)));
  return { groups: result, hidden: hidden.filter((leaf) => !visible.has(leaf.prefix)) };
}

export function sidebarPrefsFrom(groups: Navigation, hidden: NavigationLeaf[]): SidebarPrefs {
  return {
    workspace: editable((groups[0]?.leaves ?? []).map((leaf) => leaf.prefix)),
    more: editable((groups[1]?.leaves ?? []).map((leaf) => leaf.prefix)),
    hidden: editable(hidden.map((leaf) => leaf.prefix)),
  };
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
    .map((group) => ({ label: group.label, leaves: group.leaves.filter((leaf) => leaf.prefix !== PINNED_PREFIX) }))
    .filter((group) => group.leaves.length > 0);
}
