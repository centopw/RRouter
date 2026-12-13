import type { Icon } from "@phosphor-icons/react";
import type { Connection, KeyResult, Model } from "../lib/api";

export type SearchDestination = {
  to: string;
  label: string;
  group: string;
  icon: Icon;
};

export type SearchIconKind = "plus" | "plugs" | "graph" | "key" | "pulse";

export type GlobalSearchItem = {
  id: string;
  section: string;
  label: string;
  hint?: string;
  path: string;
  iconKind?: SearchIconKind;
  pageIcon?: Icon;
  monoLabel?: boolean;
  monoHint?: boolean;
};

export type GlobalSearchSection = {
  title: string;
  items: GlobalSearchItem[];
};

const PAGE_LIMIT = 8;

const ACTION_SPECS: ReadonlyArray<{
  id: string;
  label: string;
  hint: string;
  path: string;
  keywords: string;
  iconKind: SearchIconKind;
  adminOnly?: boolean;
}> = [
  {
    id: "action-create-key",
    label: "Manage API keys",
    hint: "/access/keys",
    path: "/access/keys",
    keywords: "new key token secret access",
    iconKind: "plus",
    adminOnly: true,
  },
  {
    id: "action-add-provider",
    label: "Manage provider connections",
    hint: "/providers",
    path: "/providers",
    keywords: "add connect upstream account oauth",
    iconKind: "plugs",
    adminOnly: true,
  },
  {
    id: "action-topology",
    label: "Live routing topology",
    hint: "/routing/topology",
    path: "/routing/topology",
    keywords: "map graph live upstream traffic",
    iconKind: "graph",
  },
];

export function traceCandidate(value: string): string | null {
  const query = value.trim();
  if (!query) return null;
  if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(query)) return query;
  if (/^[0-9a-f]{16,64}$/i.test(query) && /\d/.test(query)) return query;
  return null;
}

export function buildGlobalSearchResults({
  query,
  destinations,
  models,
  connections,
  keys,
  isAdmin,
  showQuickActions,
}: {
  query: string;
  destinations: ReadonlyArray<SearchDestination>;
  models: ReadonlyArray<Pick<Model, "ref" | "display" | "provider">>;
  connections: ReadonlyArray<Pick<Connection, "id" | "name" | "provider" | "email">>;
  keys: ReadonlyArray<Pick<KeyResult, "id" | "name" | "scope">>;
  isAdmin: boolean;
  showQuickActions: boolean;
}): { sections: GlobalSearchSection[]; all: GlobalSearchItem[] } {
  const trimmed = query.trim();
  const q = trimmed.toLowerCase();
  const sections: GlobalSearchSection[] = [];
  const add = (title: string, items: GlobalSearchItem[]) => {
    if (items.length > 0) sections.push({ title, items });
  };

  if (showQuickActions) {
    const actions: GlobalSearchItem[] = ACTION_SPECS
      .filter((spec) => isAdmin || !spec.adminOnly)
      .filter(
        (spec) =>
          !q ||
          spec.label.toLowerCase().includes(q) ||
          spec.keywords.toLowerCase().includes(q) ||
          spec.hint.toLowerCase().includes(q),
      )
      .map((spec) => ({
        id: spec.id,
        section: "Quick Actions",
        label: spec.label,
        hint: spec.hint,
        path: spec.path,
        iconKind: spec.iconKind,
        monoHint: true,
      }));
    add("Quick Actions", actions);
  }

  const pageHits = destinations
    .filter(
      (page) =>
        !q ||
        page.label.toLowerCase().includes(q) ||
        page.group.toLowerCase().includes(q) ||
        page.to.toLowerCase().includes(q),
    )
    .slice(0, q ? 12 : PAGE_LIMIT);
  const pageGroups: GlobalSearchSection[] = [];
  for (const page of pageHits) {
    const entry: GlobalSearchItem = {
      id: `page-${page.to}`,
      section: page.group,
      label: page.label,
      hint: page.to,
      path: page.to,
      pageIcon: page.icon,
      monoHint: true,
    };
    const group = pageGroups.find((candidate) => candidate.title === page.group);
    if (group) group.items.push(entry);
    else pageGroups.push({ title: page.group, items: [entry] });
  }
  for (const group of pageGroups) add(group.title, group.items);

  if (q) {
    add(
      "Models",
      models
        .filter(
          (model) =>
            model.ref.toLowerCase().includes(q) || (model.display?.toLowerCase().includes(q) ?? false),
        )
        .slice(0, 6)
        .map((model) => ({
          id: `model-${model.ref}`,
          section: "Models",
          label: model.ref,
          hint: model.provider,
          path: `/models?q=${encodeURIComponent(model.ref)}`,
          monoLabel: true,
        })),
    );

    add(
      "Connections",
      connections
        .filter((connection) =>
          [connection.name, connection.provider, connection.email, connection.id].some(
            (value) => value?.toLowerCase().includes(q) ?? false,
          ),
        )
        .slice(0, 5)
        .map((connection) => ({
          id: `connection-${connection.id}`,
          section: "Connections",
          label: connection.name?.trim() || connection.email || connection.provider,
          hint: connection.provider,
          path: `/providers?inspect=${encodeURIComponent(connection.id)}`,
          iconKind: "plugs",
          monoHint: true,
        })),
    );

    if (isAdmin) {
      add(
        "API keys",
        keys
          .filter((key) => (key.name?.toLowerCase().includes(q) ?? false) || key.id.toLowerCase().includes(q))
          .slice(0, 5)
          .map((key) => {
            const targetQuery = key.name?.trim() || key.id;
            return {
              id: `key-${key.id}`,
              section: "API keys",
              label: targetQuery,
              hint: key.scope,
              path: `/access/keys?q=${encodeURIComponent(targetQuery)}`,
              iconKind: "key",
              monoHint: true,
            };
          }),
      );
    }

    const trace = traceCandidate(trimmed);
    if (trace) {
      add("Trace", [
        {
          id: `trace-${trace}`,
          section: "Trace",
          label: trace,
          hint: "Open in Overview",
          path: `/usage/overview?q=${encodeURIComponent(trace)}#requests`,
          iconKind: "pulse",
          monoLabel: true,
        },
      ]);
    }
  }

  return { sections, all: sections.flatMap((section) => section.items) };
}
