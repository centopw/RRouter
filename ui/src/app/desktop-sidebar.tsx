import {
  CaretDownIcon, GithubLogoIcon, MagnifyingGlassIcon, MoonIcon, SidebarSimpleIcon, SlidersHorizontalIcon, SunIcon,
  type Icon as PhosphorIcon,
} from "@phosphor-icons/react";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { BrandLogo, BrandMark } from "../components/brand-mark";
import { useAppearance } from "../lib/appearance";
import { cx } from "../lib/cx";
import { isActivePath, type Navigation, type NavigationGroup, type NavigationLeaf } from "./navigation";
import {
  applySidebarPrefs, loadSidebarPrefs, pinnedLeaf, saveSidebarPrefs, sidebarPrefsFrom, withoutPinned,
  type SidebarPrefs,
} from "./sidebar-prefs";
import { SidebarCustomizer } from "./sidebar-customizer";
import { REPO_URL, SessionFooter, UpdateMarker, type GatewayStatus } from "./sidebar-footer";

const ROW =
  "relative flex h-[42px] shrink-0 items-center gap-3 rounded-xl text-body transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";
const FOOT_ICON =
  "grid size-9 shrink-0 place-items-center rounded-xl text-muted transition-colors hover:bg-surface-2 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-[var(--color-focus-ring)]";

export function DesktopSidebar({
  name, logo, note, version, status, groups, attention, collapsed, onCollapse, onSearch,
}: {
  name: string;
  logo?: string;
  note?: string;
  version?: string;
  status: GatewayStatus;
  groups: Navigation;
  attention: number;
  collapsed: boolean;
  onCollapse: () => void;
  onSearch: () => void;
}) {
  const { theme, setTheme } = useAppearance();
  const { pathname } = useLocation();
  const [prefs, setPrefs] = useState<SidebarPrefs>(() => loadSidebarPrefs());
  const [customizing, setCustomizing] = useState(false);
  const resolution = useMemo(() => applySidebarPrefs(groups, prefs), [groups, prefs]);
  const [primary, ...secondary] = useMemo(() => withoutPinned(resolution.groups), [resolution]);
  const pinned = useMemo(() => pinnedLeaf(groups), [groups]);
  const otherTheme = theme === "dark" ? "light" : "dark";

  useEffect(() => {
    saveSidebarPrefs(prefs);
  }, [prefs]);

  const customize = () => {
    setPrefs(sidebarPrefsFrom(resolution.groups, resolution.hidden));
    setCustomizing(true);
  };
  const row = (leaf: NavigationLeaf, nested = false) => (
    <NavRow
      key={leaf.prefix}
      leaf={leaf}
      active={isActivePath(pathname, leaf.prefix)}
      collapsed={collapsed}
      nested={nested}
      attention={leaf.prefix === "/providers" ? attention : 0}
    />
  );

  return (
    <aside
      className={cx(
        "sidebar my-2.5 ml-2.5 hidden shrink-0 flex-col rounded-2xl bg-sidebar p-3.5 min-[1024px]:flex",
        collapsed ? "w-[72px]" : "w-[228px]",
      )}
    >
      <Link
        to="/"
        viewTransition
        aria-label={name}
        className={cx("mb-3 flex h-11 shrink-0 items-center gap-2.5 rounded-xl", collapsed ? "justify-center" : "px-3")}
      >
        <Brand name={name} logo={logo} compact={collapsed} />
      </Link>

      <button
        type="button"
        onClick={onSearch}
        aria-label="Search"
        title={collapsed ? "Search" : undefined}
        className={cx(ROW, "mb-3 bg-surface-2 text-muted hover:text-fg", collapsed ? "justify-center" : "px-3")}
      >
        <MagnifyingGlassIcon size={18} aria-hidden className="shrink-0" />
        {collapsed ? null : (
          <>
            <span>Search</span>
            <kbd className="ml-auto font-sans text-small">⌘K</kbd>
          </>
        )}
      </button>

      <nav aria-label="Dashboard" className="nav-scroll min-h-0 flex-1 overflow-y-auto">
        {customizing && !collapsed ? (
          <SidebarCustomizer
            groups={groups}
            hidden={resolution.hidden}
            prefs={prefs}
            onChange={setPrefs}
            onDone={() => setCustomizing(false)}
          />
        ) : (
          <>
            <ul aria-label={primary?.label} className="flex flex-col gap-0.5">
              {primary?.leaves.map((leaf) => row(leaf))}
            </ul>
            <div className="mt-3.5 flex flex-col gap-0.5">
              {secondary.map((group) => (
                <NavGroup
                  key={group.label}
                  group={group}
                  collapsed={collapsed}
                  containsActive={group.leaves.some((leaf) => isActivePath(pathname, leaf.prefix))}
                  onExpand={onCollapse}
                >
                  {group.leaves.map((leaf) => row(leaf, true))}
                </NavGroup>
              ))}
              {pinned ? <ul className="contents">{row(pinned)}</ul> : null}
            </div>
          </>
        )}
      </nav>

      <div className="flex shrink-0 flex-col gap-2 pt-3">
        {status === "Offline" ? (
          <p role="status" title="Gateway offline" className="rounded-xl bg-tile-coral px-3 py-2 text-center text-small font-semibold text-tile-ink">
            {collapsed ? "!" : "Gateway offline"}
          </p>
        ) : null}
        {!collapsed && note?.trim() ? (
          <p className="truncate px-2 text-small text-muted" title={note.trim()}>{note.trim()}</p>
        ) : null}
        <UpdateMarker collapsed={collapsed} />
        <SessionFooter collapsed={collapsed} />
        <div className={cx("flex items-center", collapsed && "flex-col")}>
          <button
            type="button"
            onClick={() => setTheme(otherTheme)}
            aria-label={`Switch to ${otherTheme} theme`}
            title={`Switch to ${otherTheme} theme`}
            className={FOOT_ICON}
          >
            {theme === "dark" ? <SunIcon size={18} aria-hidden /> : <MoonIcon size={18} aria-hidden />}
          </button>
          {collapsed ? null : (
            <button type="button" onClick={customize} aria-label="Customize sidebar" title="Customize sidebar" className={FOOT_ICON}>
              <SlidersHorizontalIcon size={18} aria-hidden />
            </button>
          )}
          <a href={REPO_URL} target="_blank" rel="noopener noreferrer" aria-label="Star RRouter on GitHub" title="Star RRouter on GitHub" className={FOOT_ICON}>
            <GithubLogoIcon size={18} aria-hidden />
          </a>
          <button
            type="button"
            onClick={onCollapse}
            aria-label={collapsed ? "Expand sidebar" : "Collapse sidebar"}
            aria-expanded={!collapsed}
            title={collapsed ? "Expand sidebar" : "Collapse sidebar"}
            className={FOOT_ICON}
          >
            <SidebarSimpleIcon size={18} aria-hidden />
          </button>
          {!collapsed && version ? <span className="ml-auto pr-1 text-small text-muted">{version}</span> : null}
        </div>
      </div>
    </aside>
  );
}

export function Brand({ name, logo, compact = false }: { name: string; logo?: string; compact?: boolean }) {
  if (logo) {
    return (
      <>
        <img src={logo} alt="" className="h-7 w-auto max-w-10 shrink-0 object-contain" />
        {compact ? null : <span className="min-w-0 truncate text-body font-semibold">{name}</span>}
      </>
    );
  }
  if (name === "RRouter" && !compact) return <BrandLogo decorative className="h-7 w-auto shrink-0 text-fg" />;
  return (
    <>
      <BrandMark decorative className="h-7 w-7 shrink-0 text-fg" />
      {compact ? null : <span className="min-w-0 truncate text-body font-semibold">{name}</span>}
    </>
  );
}

export function AttentionCount({ count, className }: { count: number; className?: string }) {
  if (count === 0) return null;
  return (
    <span className={cx("grid h-[22px] min-w-[22px] place-items-center rounded-lg bg-tile-amber px-1 text-small font-bold text-tile-ink", className)}>
      {count}
      <span className="sr-only"> need attention</span>
    </span>
  );
}

function NavRow({ leaf, active, collapsed, nested, attention }: {
  leaf: NavigationLeaf;
  active: boolean;
  collapsed: boolean;
  nested: boolean;
  attention: number;
}) {
  const Icon = leaf.icon;
  return (
    <li>
      <Link
        to={leaf.to}
        viewTransition
        aria-current={active ? "page" : undefined}
        title={collapsed ? leaf.label : undefined}
        className={cx(
          ROW,
          collapsed ? "justify-center" : nested ? "h-9 pl-[42px] pr-3" : "px-3",
          active ? "nav-active font-semibold text-tile-ink" : "text-muted hover:text-fg",
        )}
      >
        {nested && !collapsed ? null : <Icon size={18} aria-hidden className="relative shrink-0" />}
        <span className={collapsed ? "sr-only" : "relative truncate"}>{leaf.label}</span>
        <AttentionCount count={attention} className={collapsed ? "absolute -right-1 -top-1" : "relative ml-auto"} />
      </Link>
    </li>
  );
}

function NavGroup({ group, collapsed, containsActive, onExpand, children }: {
  group: NavigationGroup;
  collapsed: boolean;
  containsActive: boolean;
  onExpand: () => void;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(containsActive);
  const Icon: PhosphorIcon = group.icon ?? SlidersHorizontalIcon;
  useEffect(() => {
    if (containsActive) setOpen(true);
  }, [containsActive]);
  return (
    <div>
      <button
        type="button"
        aria-expanded={open && !collapsed}
        title={collapsed ? group.label : undefined}
        onClick={() => {
          if (collapsed) {
            setOpen(true);
            onExpand();
          } else {
            setOpen(!open);
          }
        }}
        className={cx(
          ROW,
          "w-full",
          collapsed ? "justify-center" : "px-3",
          collapsed && containsActive ? "nav-active text-tile-ink" : "text-muted hover:text-fg",
        )}
      >
        <Icon size={18} aria-hidden className="relative shrink-0" />
        <span className={collapsed ? "sr-only" : "truncate"}>{group.label}</span>
        {collapsed ? null : (
          <CaretDownIcon size={14} aria-hidden className={cx("ml-auto shrink-0 transition-transform duration-[var(--duration-caret)]", open && "rotate-180")} />
        )}
      </button>
      {open && !collapsed ? <ul aria-label={group.label} className="flex flex-col gap-0.5">{children}</ul> : null}
    </div>
  );
}
