import {
  ArrowsSplit, ChartLineUp, ChatCircleText, Cube, Funnel, GearSix, Heartbeat,
  Key, Lightning, ListBullets, MagnifyingGlass, Plugs, Pulse, RocketLaunch,
  Scroll, SortAscending, SquaresFour, User, UsersThree, WebhooksLogo, type Icon,
} from "@phosphor-icons/react";

type Destination = { to: string; label: string; adminOnly?: boolean };

const SECTIONS = {
  playground: [
    { to: "/playground/chat", label: "Chat", adminOnly: true },
    { to: "/playground/templates", label: "Templates" },
    { to: "/playground/evals", label: "Evals" },
  ],
  routing: [
    { to: "/routing/presets", label: "Presets", adminOnly: true },
    { to: "/routing/combos", label: "Combos", adminOnly: true },
    { to: "/routing/aliases", label: "Aliases", adminOnly: true },
    { to: "/routing/topology", label: "Topology" },
  ],
  settings: [
    { to: "/settings/general", label: "General", adminOnly: true },
    { to: "/settings/runtime", label: "Runtime", adminOnly: true },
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
type NavGroup = { label: string; leaves: NavLeaf[] };

const GROUPS: NavGroup[] = [
  {
    label: "Monitor",
    leaves: [
      { to: "/quickstart", label: "Quick start", icon: RocketLaunch },
      { to: "/activity", label: "Activity", icon: Pulse },
      { to: "/usage", label: "Usage", icon: ChartLineUp },
      { to: "/playground", label: "Playground", icon: ChatCircleText, section: "playground" },
    ],
  },
  {
    label: "Routing",
    leaves: [
      { to: "/providers", label: "Providers", icon: Plugs },
      { to: "/free-mode", label: "Free mode", icon: Lightning, adminOnly: true },
      { to: "/models", label: "Models", icon: SquaresFour },
      { to: "/routing", label: "Presets, aliases & combos", icon: ArrowsSplit, section: "routing" },
      { to: "/compression", label: "Compression", icon: Funnel, adminOnly: true },
      { to: "/capability/search", label: "Search", icon: MagnifyingGlass, adminOnly: true },
      { to: "/capability/rerank", label: "Rerank", icon: SortAscending, adminOnly: true },
      { to: "/capability/embeddings", label: "Embeddings", icon: Cube, adminOnly: true },
    ],
  },
  {
    label: "Access",
    leaves: [
      { to: "/access/keys", label: "API keys", icon: Key, adminOnly: true },
      { to: "/access/teams", label: "Teams", icon: UsersThree },
      { to: "/access/users", label: "Users", icon: User, adminOnly: true },
      { to: "/access/audit", label: "Audit", icon: Scroll, adminOnly: true },
    ],
  },
  {
    label: "System",
    leaves: [
      { to: "/system/health", label: "Health", icon: Heartbeat, adminOnly: true },
      { to: "/system/logs", label: "Logs", icon: ListBullets, adminOnly: true },
      { to: "/system/webhooks", label: "Webhooks", icon: WebhooksLogo, adminOnly: true },
    ],
  },
  {
    label: "You",
    leaves: [{ to: "/settings", label: "Settings", icon: GearSix, section: "settings" }],
  },
];

/** Resolve the visible groups, their landing pages and all searchable section tabs together. */
export function navigationFor(isAdmin: boolean) {
  return GROUPS.map(({ label, leaves }) => ({
    label,
    leaves: leaves.filter((leaf) => isAdmin || !leaf.adminOnly).map((leaf) => {
      const tabs = leaf.section ? sectionTabs(leaf.section, isAdmin) : [];
      const home = tabs[0];
      return {
        label: tabs.length === 1 && home ? home.label : leaf.label,
        icon: leaf.icon,
        to: home?.to ?? leaf.to,
        prefix: leaf.to,
        tabs,
      };
    }),
  })).filter((group) => group.leaves.length > 0);
}

export type Navigation = ReturnType<typeof navigationFor>;

export function isActivePath(pathname: string, prefix: string) {
  return pathname === prefix || pathname.startsWith(prefix + "/");
}

/** Give each searchable page a single entry, including tabs that have no sidebar link. */
export function paletteDestinations(groups: Navigation) {
  return groups.flatMap((group) => group.leaves.flatMap((leaf) => {
    const destinations = leaf.tabs.length > 1
      ? leaf.tabs.map((tab) => ({ to: tab.to, label: leaf.label + " · " + tab.label }))
      : [leaf];
    return destinations.map(({ to, label }) => ({ to, label, group: group.label, icon: leaf.icon }));
  }));
}
