import {
  ArrowsSplit, ChartLineUp, ChatCircleText, Cube, Funnel, GearSix, Heartbeat,
  Key, ListBullets, MagnifyingGlass, Plugs, RocketLaunch,
  Scroll, Shield, SlidersHorizontal, SortAscending, SquaresFour, Stack, User, UsersThree, WebhooksLogo, type Icon,
} from "@phosphor-icons/react";

type Destination = { to: string; label: string; adminOnly?: boolean };

const SECTIONS = {
  usage: [
    { to: "/usage/overview", label: "Overview" },
    { to: "/usage/context", label: "Context" },
  ],
  playground: [
    { to: "/playground/chat", label: "Chat", adminOnly: true },
    { to: "/playground/templates", label: "Templates" },
    { to: "/playground/evals", label: "Evals" },
  ],
  routing: [
    { to: "/routing/presets", label: "Presets", adminOnly: true },
    { to: "/routing/aliases", label: "Aliases", adminOnly: true },
    { to: "/routing/free-mode", label: "Free mode", adminOnly: true },
    { to: "/routing/topology", label: "Topology" },
  ],
  settings: [
    { to: "/settings/general", label: "General", adminOnly: true },
    { to: "/settings/runtime", label: "Runtime", adminOnly: true },
    { to: "/settings/resources", label: "Resources", adminOnly: true },
    { to: "/settings/profile", label: "Profile" },
    { to: "/settings/appearance", label: "Appearance" },
    { to: "/settings/security", label: "Security" },
    { to: "/settings/sessions", label: "Sessions" },
  ],
} satisfies Record<string, Destination[]>;

export type Section = keyof typeof SECTIONS;

export function sectionTabs(section: Section, isAdmin: boolean): Destination[] {
  return SECTIONS[section].filter((tab) => isAdmin || !("adminOnly" in tab && tab.adminOnly));
}

export function sectionHome(section: Section, isAdmin: boolean) {
  return sectionTabs(section, isAdmin)[0]!.to;
}

type NavLeaf = Destination & { icon: Icon; section?: Section };
type NavGroup = { label: string; icon?: Icon; leaves: NavLeaf[] };

export const WORKSPACE_GROUP = "Workspace";
export const ROUTING_GROUP = "Routing";
export const ACCESS_GROUP = "Access";
export const SYSTEM_GROUP = "System";
export const DOMAIN_GROUPS = [WORKSPACE_GROUP, ROUTING_GROUP, ACCESS_GROUP, SYSTEM_GROUP] as const;

const GROUPS: NavGroup[] = [
  {
    label: WORKSPACE_GROUP,
    leaves: [
      { to: "/providers", label: "Providers", icon: Plugs },
      { to: "/models", label: "Models", icon: SquaresFour },
      { to: "/usage", label: "Usage", icon: ChartLineUp, section: "usage" },
      { to: "/access/keys", label: "API keys", icon: Key, adminOnly: true },
    ],
  },
  {
    label: ROUTING_GROUP,
    icon: ArrowsSplit,
    leaves: [
      { to: "/quickstart", label: "Quick start", icon: RocketLaunch },
      { to: "/combos", label: "Combos", icon: ArrowsSplit, adminOnly: true },
      { to: "/playground", label: "Playground", icon: ChatCircleText, section: "playground" },
      { to: "/routing", label: "Presets", icon: Stack, section: "routing" },
      { to: "/compression", label: "Compression", icon: Funnel, adminOnly: true },
      { to: "/capability/search", label: "Search", icon: MagnifyingGlass, adminOnly: true },
      { to: "/capability/rerank", label: "Rerank", icon: SortAscending, adminOnly: true },
      { to: "/capability/embeddings", label: "Embeddings", icon: Cube, adminOnly: true },
    ],
  },
  {
    label: ACCESS_GROUP,
    icon: Shield,
    leaves: [
      { to: "/access/teams", label: "Teams", icon: UsersThree },
      { to: "/access/users", label: "Users", icon: User, adminOnly: true },
      { to: "/access/audit", label: "Audit", icon: Scroll, adminOnly: true },
    ],
  },
  {
    label: SYSTEM_GROUP,
    icon: SlidersHorizontal,
    leaves: [
      { to: "/system/health", label: "Health", icon: Heartbeat, adminOnly: true },
      { to: "/system/logs", label: "Logs", icon: ListBullets, adminOnly: true },
      { to: "/system/webhooks", label: "Webhooks", icon: WebhooksLogo, adminOnly: true },
      { to: "/settings", label: "Settings", icon: GearSix, section: "settings" },
    ],
  },
];

const DEFAULT_GROUP_BY_PREFIX = new Map<string, string>(
  GROUPS.flatMap((group) => group.leaves.map((leaf) => [leaf.to, group.label] as const)),
);

export function defaultGroupFor(prefix: string): string {
  return DEFAULT_GROUP_BY_PREFIX.get(prefix) ?? ROUTING_GROUP;
}

export type NavigationLeaf = {
  label: string;
  icon: Icon;
  to: string;
  prefix: string;
  tabs: Destination[];
};

export type NavigationGroup = { label: string; icon?: Icon; leaves: NavigationLeaf[] };

export type Navigation = NavigationGroup[];

export function navigationFor(isAdmin: boolean): Navigation {
  return GROUPS.map(({ label, icon, leaves }) => ({
    label,
    icon,
    leaves: leaves.filter((leaf) => isAdmin || !leaf.adminOnly).map((leaf) => {
      const tabs = leaf.section ? sectionTabs(leaf.section, isAdmin) : [];
      const home = tabs[0];
      return {
        label: leaf.section && tabs.length === 1 && home ? home.label : leaf.label,
        icon: leaf.icon,
        to: home?.to ?? leaf.to,
        prefix: leaf.to,
        tabs,
      };
    }),
  })).filter((group) => group.leaves.length > 0);
}

export function isActivePath(pathname: string, prefix: string) {
  return pathname === prefix || pathname.startsWith(prefix + "/");
}

export function paletteDestinations(groups: Navigation) {
  return groups.flatMap((group) => group.leaves.flatMap((leaf) => {
    const destinations = leaf.tabs.length > 1
      ? leaf.tabs.map((tab) => ({ to: tab.to, label: leaf.label + " · " + tab.label }))
      : [leaf];
    return destinations.map(({ to, label }) => ({ to, label, group: group.label, icon: leaf.icon }));
  }));
}
