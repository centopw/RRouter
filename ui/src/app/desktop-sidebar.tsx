import { DndContext, KeyboardSensor, PointerSensor, closestCenter, useSensor, useSensors, type DragEndEvent } from "@dnd-kit/core";
import { SortableContext, arrayMove, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import {
  ArrowDownIcon, ArrowUpIcon, CaretDownIcon, CheckIcon, DotsSixVerticalIcon, GearSixIcon, PlusIcon, PushPinIcon,
  SidebarSimpleIcon, SlidersHorizontalIcon, SquaresFourIcon, XIcon, type Icon as PhosphorIcon,
} from "@phosphor-icons/react";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { Link, useLocation } from "react-router-dom";
import { BrandLogo, BrandMark } from "../components/brand-mark";
import { cx } from "../lib/cx";
import { useAppearance } from "../lib/appearance";
import { isActivePath, MORE_GROUP, type Navigation, type NavigationGroup, type NavigationLeaf } from "./navigation";
import { applySidebarPrefs, emptySidebarPrefs, loadSidebarPrefs, PINNED_PREFIX, pinnedLeaf, resetSidebarPrefs, saveSidebarPrefs, sidebarPrefsFrom, withoutPinned, type SidebarPrefs } from "./sidebar-prefs";
import { SessionFooter, StarLink, UpdateMarker, type GatewayStatus } from "./sidebar-footer";

export type NavCounts = {
  models?: number;
  apiKeys?: number;
  up?: number;
  total?: number;
};

const statusDot: Record<GatewayStatus, string> = {
  Online: "bg-[var(--color-pos)]",
  Offline: "bg-[var(--color-neg)]",
  Connecting: "bg-faint",
};

const statusText: Record<GatewayStatus, string> = {
  Online: "text-[var(--color-pos)]",
  Offline: "text-[var(--color-neg)]",
  Connecting: "text-bgw-muted",
};

export function DesktopSidebar({
  name, logo, note, version, status, groups, counts, isAdmin, collapsed, onCollapse,
}: {
  name: string;
  logo?: string;
  note?: string;
  version?: string;
  status: GatewayStatus;
  groups: Navigation;
  counts: NavCounts;
  isAdmin: boolean;
  collapsed: boolean;
  onCollapse: () => void;
}) {
  const { theme } = useAppearance();
  const { pathname } = useLocation();
  const settingsActive = isActivePath(pathname, PINNED_PREFIX);
  const defaultBrand = !logo && name === "RRouter";
  const [prefs, setPrefs] = useState<SidebarPrefs>(() => loadSidebarPrefs());
  const [customizing, setCustomizing] = useState(false);
  const resolution = useMemo(() => applySidebarPrefs(groups, prefs), [groups, prefs]);
  const editable = useMemo(() => withoutPinned(resolution.groups), [resolution]);
  const pinned = useMemo(() => pinnedLeaf(groups), [groups]);
  const [primary, ...rest] = editable;
  const more = rest.find((group) => group.label === MORE_GROUP) ?? rest[0];
  const up = counts.up !== undefined && counts.total !== undefined ? `${counts.up}/${counts.total} up` : undefined;
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  useEffect(() => {
    saveSidebarPrefs(prefs);
  }, [prefs]);

  const leaves = useMemo(() => {
    const map = new Map<string, NavigationLeaf>();
    for (const group of groups) for (const leaf of group.leaves) if (!map.has(leaf.prefix)) map.set(leaf.prefix, leaf);
    return map;
  }, [groups]);
  const workspaceLeaves = prefs.workspace.map((prefix) => leaves.get(prefix)).filter((leaf): leaf is NavigationLeaf => Boolean(leaf));
  const moreLeaves = prefs.more.map((prefix) => leaves.get(prefix)).filter((leaf): leaf is NavigationLeaf => Boolean(leaf));

  const setLists = (workspace: string[], moreList: string[]) => setPrefs({ workspace, more: moreList, hidden: prefs.hidden });

  const beginCustomize = () => {
    setPrefs(sidebarPrefsFrom(resolution.groups, resolution.hidden));
    setCustomizing(true);
  };

  const finishCustomize = () => {
    setPrefs(saveSidebarPrefs(prefs));
    setCustomizing(false);
  };

  const resetAll = () => {
    const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
    resetSidebarPrefs();
    setPrefs(sidebarPrefsFrom(defaults.groups, defaults.hidden));
  };

  const shift = (prefix: string, delta: -1 | 1) => {
    const container = prefs.workspace.includes(prefix) ? "workspace" : prefs.more.includes(prefix) ? "more" : null;
    if (!container) return;
    const list = [...prefs[container]];
    const from = list.indexOf(prefix);
    const to = from + delta;
    if (from < 0 || to < 0 || to >= list.length) return;
    list.splice(to, 0, ...list.splice(from, 1));
    if (container === "workspace") setLists(list, prefs.more);
    else setLists(prefs.workspace, list);
  };

  const placeIn = (prefix: string, target: "workspace" | "more") => {
    const source = target === "workspace" ? "more" : "workspace";
    if (!prefs[source].includes(prefix)) return;
    if (source === "workspace" && prefs.workspace.length <= 1) return;
    if (target === "workspace") setLists([...prefs.workspace, prefix], prefs.more.filter((item) => item !== prefix));
    else setLists(prefs.workspace.filter((item) => item !== prefix), [...prefs.more, prefix]);
  };

  const hideLeaf = (prefix: string) => {
    if (prefs.workspace.includes(prefix) && prefs.workspace.length <= 1) return;
    setPrefs({
      workspace: prefs.workspace.filter((item) => item !== prefix),
      more: prefs.more.filter((item) => item !== prefix),
      hidden: [...prefs.hidden.filter((item) => item !== prefix), prefix],
    });
  };

  const showLeaf = (prefix: string) => {
    setPrefs({
      workspace: prefs.workspace,
      more: [...prefs.more.filter((item) => item !== prefix), prefix],
      hidden: prefs.hidden.filter((item) => item !== prefix),
    });
  };

  const onDragEnd = ({ active, over }: DragEndEvent) => {
    if (!over || active.id === over.id) return;
    const moved = String(active.id);
    const target = String(over.id);
    const from = prefs.workspace.includes(moved) ? "workspace" : prefs.more.includes(moved) ? "more" : null;
    const to = prefs.workspace.includes(target) ? "workspace" : prefs.more.includes(target) ? "more" : null;
    if (!from || !to) return;
    if (from === to) {
      const list = from === "workspace" ? prefs.workspace : prefs.more;
      const reordered = arrayMove(list, list.indexOf(moved), list.indexOf(target));
      if (from === "workspace") setLists(reordered, prefs.more);
      else setLists(prefs.workspace, reordered);
      return;
    }
    if (from === "workspace" && prefs.workspace.length <= 1) return;
    const source = from === "workspace" ? prefs.workspace : prefs.more;
    const destination = [...(to === "workspace" ? prefs.workspace : prefs.more)];
    const index = destination.indexOf(target);
    destination.splice(index < 0 ? destination.length : index, 0, moved);
    if (to === "workspace") setLists(destination, source);
    else setLists(source, destination);
  };

  return (
    <aside className={cx(
      "hidden shrink-0 flex-col bg-[var(--color-sidebar)] transition-[width] duration-200 min-[1024px]:flex",
      collapsed ? "w-[68px]" : "w-64",
    )}>
      <div className={cx("flex h-14 shrink-0 items-center", collapsed ? "px-3" : "px-5")}>
        {collapsed ? (
          <button
            type="button"
            onClick={onCollapse}
            aria-label="expand sidebar"
            aria-expanded={false}
            title="expand sidebar"
            className="group relative flex h-10 w-10 shrink-0 items-center justify-center rounded-lg hover:bg-bgw-elevated focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
          >
            {logo ? (
              <img
                src={logo}
                alt=""
                width={30}
                height={30}
                className="h-[30px] w-auto max-w-9 select-none object-contain transition-opacity group-hover:opacity-0 group-focus-visible:opacity-0"
              />
            ) : (
              <BrandMark
                decorative
                surface={theme}
                className="h-[30px] w-9 select-none transition-opacity group-hover:opacity-0 group-focus-visible:opacity-0"
              />
            )}
            <SidebarSimpleIcon
              size={17}
              aria-hidden
              className="absolute text-bgw-muted opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100"
            />
          </button>
        ) : (
          <div className="flex items-center justify-between gap-2 px-1">
            <Link to="/" aria-label={name} className="flex min-w-0 items-center gap-2.5">
              {logo ? (
                <img
                  src={logo}
                  alt=""
                  width={26}
                  height={26}
                  className="h-6 w-auto max-w-12 shrink-0 select-none object-contain"
                />
              ) : defaultBrand ? (
                <BrandLogo decorative className="h-6 w-auto shrink-0 select-none text-bgw-ink" />
              ) : (
                <BrandMark decorative surface={theme} className="h-6 w-9 shrink-0 select-none" />
              )}
              {logo || !defaultBrand ? (
                <span className="min-w-0 truncate text-sm font-semibold tracking-[-0.01em] text-bgw-ink">{name}</span>
              ) : null}
              {version ? (
                <span className="shrink-0 rounded bg-[var(--color-pos-tint)] px-1.5 py-0.5 font-mono text-[10px] font-semibold text-[var(--color-pos)]">
                  v{version}
                </span>
              ) : null}
            </Link>
            <button
              type="button"
              onClick={onCollapse}
              aria-label="collapse sidebar"
              aria-expanded
              title="collapse sidebar"
              className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-bgw-muted transition-colors hover:bg-bgw-elevated hover:text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
            >
              <SidebarSimpleIcon size={15} aria-hidden />
            </button>
          </div>
        )}
      </div>

      <div className="flex min-h-0 flex-1 flex-col border-r border-bgw-border">
        {!collapsed && (
          <div className="mx-4 mt-4 flex items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2 text-[11px]">
            <span className="inline-flex min-w-0 items-center gap-1.5 font-medium text-bgw-ink">
              <span aria-hidden className={cx("size-2 shrink-0 rounded-full", statusDot[status])} />
              <span className="truncate">Gateway {status}</span>
            </span>
            {up ? (
              <span className={cx("shrink-0 font-mono font-semibold tabular-nums", statusText[status])}>{up}</span>
            ) : null}
          </div>
        )}

        <nav aria-label="Dashboard" className="nav-scroll mt-4 min-h-0 flex-1 overflow-y-auto px-3 pb-3">
          {collapsed ? (
            <CollapsedLinks groups={editable} pathname={pathname} />
          ) : customizing ? (
            <>
              <div className="mb-3 flex items-center gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated px-2.5 py-1.5">
                <SlidersHorizontalIcon size={14} aria-hidden className="shrink-0 text-bgw-muted" />
                <span className="min-w-0 flex-1 truncate text-xs font-semibold text-bgw-ink">Customize</span>
                <button
                  type="button"
                  onClick={resetAll}
                  className="rounded-lg px-2 py-1 text-[11px] font-medium text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink"
                >
                  Reset
                </button>
                <button
                  type="button"
                  onClick={finishCustomize}
                  className="inline-flex items-center gap-1 rounded-lg bg-bgw-primary px-2 py-1 text-[11px] font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover"
                >
                  Done
                  <CheckIcon size={11} aria-hidden />
                </button>
              </div>
              <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd}>
                <div className="flex flex-col gap-3">
                  <div>
                    <div className="flex items-center justify-between px-3 pb-1.5">
                      <span className="font-mono text-[10px] uppercase tracking-wider text-bgw-muted">{primary?.label ?? "Workspace"}</span>
                      <span className="font-mono text-[10px] tabular-nums text-faint">{workspaceLeaves.length}</span>
                    </div>
                    <SortableContext items={prefs.workspace} strategy={verticalListSortingStrategy}>
                      <ul aria-label="Customize Workspace" className="flex flex-col gap-1">
                        {workspaceLeaves.map((leaf, index) => (
                          <CustomizeRow
                            key={leaf.prefix}
                            leaf={leaf}
                            counts={counts}
                            canShiftUp={index > 0}
                            canShiftDown={index < workspaceLeaves.length - 1}
                            canHide={prefs.workspace.length > 1}
                            toggleLabel="Move to More"
                            toggleIcon={SquaresFourIcon}
                            onShiftUp={() => shift(leaf.prefix, -1)}
                            onShiftDown={() => shift(leaf.prefix, 1)}
                            onToggle={() => placeIn(leaf.prefix, "more")}
                            onHide={() => hideLeaf(leaf.prefix)}
                          />
                        ))}
                      </ul>
                    </SortableContext>
                  </div>
                  <div className="border-t border-bgw-border pt-3">
                    <div className="flex items-center justify-between px-3 pb-1.5">
                      <span className="font-mono text-[10px] uppercase tracking-wider text-bgw-muted">{more?.label ?? MORE_GROUP}</span>
                      <span className="font-mono text-[10px] tabular-nums text-faint">{moreLeaves.length}</span>
                    </div>
                    <SortableContext items={prefs.more} strategy={verticalListSortingStrategy}>
                      <ul aria-label="Customize More" className="flex flex-col gap-1">
                        {moreLeaves.map((leaf, index) => (
                          <CustomizeRow
                            key={leaf.prefix}
                            leaf={leaf}
                            counts={counts}
                            canShiftUp={index > 0}
                            canShiftDown={index < moreLeaves.length - 1}
                            canHide
                            toggleLabel="Pin to Workspace"
                            toggleIcon={PushPinIcon}
                            onShiftUp={() => shift(leaf.prefix, -1)}
                            onShiftDown={() => shift(leaf.prefix, 1)}
                            onToggle={() => placeIn(leaf.prefix, "workspace")}
                            onHide={() => hideLeaf(leaf.prefix)}
                          />
                        ))}
                      </ul>
                    </SortableContext>
                  </div>
                  {resolution.hidden.length > 0 ? (
                    <div className="border-t border-bgw-border pt-3">
                      <div className="px-3 pb-1.5 font-mono text-[10px] uppercase tracking-wider text-bgw-muted">
                        Hidden ({resolution.hidden.length})
                      </div>
                      <ul aria-label="Hidden items" className="flex flex-col gap-0.5">
                        {resolution.hidden.map((leaf) => {
                          const Icon = leaf.icon;
                          return (
                            <li key={leaf.prefix} className="flex items-center gap-2 rounded-lg px-2 py-1.5">
                              <Icon size={14} aria-hidden className="shrink-0 text-faint" />
                              <span className="min-w-0 flex-1 truncate text-xs text-bgw-muted line-through">{leaf.label}</span>
                              <button
                                type="button"
                                onClick={() => showLeaf(leaf.prefix)}
                                title={`Show ${leaf.label}`}
                                aria-label={`Show ${leaf.label}`}
                                className="shrink-0 rounded-md border border-bgw-border px-1.5 py-0.5 text-[10px] font-medium text-bgw-muted transition-colors hover:bg-bgw-elevated hover:text-bgw-ink"
                              >
                                + Show
                              </button>
                            </li>
                          );
                        })}
                      </ul>
                    </div>
                  ) : null}
                </div>
              </DndContext>
            </>
          ) : (
            <>
              <div className="flex items-center justify-between gap-2 px-3 pb-1.5">
                <span className="font-mono text-[10px] uppercase tracking-wider text-bgw-muted">{primary?.label}</span>
                <button
                  type="button"
                  onClick={beginCustomize}
                  aria-label="Customize sidebar"
                  title="Customize sidebar"
                  className="flex h-5 w-5 shrink-0 items-center justify-center rounded-md text-faint transition-colors hover:bg-bgw-elevated hover:text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
                >
                  <SlidersHorizontalIcon size={13} aria-hidden />
                </button>
              </div>
              <ul aria-label={primary?.label} className="flex flex-col gap-1">
                {(primary?.leaves ?? []).map((leaf) => (
                  <PrimaryLink key={leaf.prefix} leaf={leaf} active={isActivePath(pathname, leaf.prefix)} counts={counts} isAdmin={isAdmin} />
                ))}
              </ul>
              {more ? <MoreMenu group={more} pathname={pathname} counts={counts} isAdmin={isAdmin} /> : null}
            </>
          )}
        </nav>

        {pinned ? (
          <div className="border-t border-bgw-border px-4 py-2">
            {collapsed ? (
              <Link
                to={pinned.to}
                title="Settings"
                aria-label="Settings"
                aria-current={settingsActive ? "page" : undefined}
                className={cx(
                  "mx-auto flex h-9 w-9 items-center justify-center rounded-xl transition-colors",
                  settingsActive
                    ? "bg-bgw-primary-soft text-bgw-primary"
                    : "text-bgw-muted hover:bg-bgw-subtle hover:text-bgw-ink",
                )}
              >
                <GearSixIcon size={18} weight={settingsActive ? "bold" : "regular"} aria-hidden />
              </Link>
            ) : (
              <Link
                to={pinned.to}
                aria-current={settingsActive ? "page" : undefined}
                className={cx(
                  "flex items-center gap-2.5 rounded-xl px-3 py-2 text-sm transition-colors",
                  settingsActive
                    ? "bg-bgw-primary-soft font-semibold text-bgw-primary"
                    : "font-medium text-bgw-muted hover:bg-bgw-subtle hover:text-bgw-ink",
                )}
              >
                <GearSixIcon size={18} weight={settingsActive ? "bold" : "regular"} aria-hidden className="shrink-0" />
                <span className="truncate">Settings</span>
              </Link>
            )}
          </div>
        ) : null}

        <div className="shrink-0">
          {!collapsed && note?.trim() ? (
            <p className="mx-4 mb-2 truncate text-[11px] text-faint" title={note.trim()}>{note.trim()}</p>
          ) : null}
          <UpdateMarker collapsed={collapsed} />
          <StarLink collapsed={collapsed} />
          <SessionFooter collapsed={collapsed} />
        </div>
      </div>
    </aside>
  );
}

function monogramPill(value: string, active: boolean) {
  return (
    <span className={cx(
      "shrink-0 rounded-md px-1.5 py-0.5 font-mono text-[11px] tabular-nums",
      active ? "bg-bgw-surface text-bgw-primary" : "text-bgw-muted",
    )}>
      {value}
    </span>
  );
}

function leafBadge(leaf: NavigationLeaf, counts: NavCounts, active = false): ReactNode {
  if (leaf.prefix === "/models" && counts.models !== undefined) return monogramPill(counts.models.toLocaleString(), active);
  if (leaf.prefix === "/usage") return <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-[var(--color-pos)]" />;
  if (leaf.prefix === "/access/keys" && counts.apiKeys !== undefined) return monogramPill(counts.apiKeys.toLocaleString(), active);
  return null;
}

function providerAdd(leaf: NavigationLeaf, isAdmin: boolean): ReactNode {
  if (leaf.prefix !== "/providers" || !isAdmin) return null;
  return (
    <Link
      to="/providers?add=1"
      aria-label="Add provider"
      title="Add provider"
      className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md border border-bgw-border bg-bgw-elevated text-bgw-ink transition-colors hover:bg-bgw-subtle"
    >
      <PlusIcon size={14} aria-hidden />
    </Link>
  );
}

function PrimaryLink({ leaf, active, counts, isAdmin }: { leaf: NavigationLeaf; active: boolean; counts: NavCounts; isAdmin: boolean }) {
  const Icon = leaf.icon;
  return (
    <li>
      <div className={cx(
        "flex items-center gap-1 rounded-xl px-3 py-2.5 text-sm transition-colors",
        active
          ? "bg-bgw-primary-soft font-semibold text-bgw-primary"
          : "font-medium text-bgw-muted hover:bg-bgw-elevated hover:text-bgw-ink",
      )}>
        <Link to={leaf.to} aria-current={active ? "page" : undefined} className="flex min-w-0 flex-1 items-center gap-2.5">
          <Icon size={18} weight={active ? "bold" : "regular"} aria-hidden className="shrink-0" />
          <span className="truncate">{leaf.label}</span>
        </Link>
        {providerAdd(leaf, isAdmin)}
        {leafBadge(leaf, counts, active)}
      </div>
    </li>
  );
}

function MoreMenu({ group, pathname, counts, isAdmin }: { group: NavigationGroup; pathname: string; counts: NavCounts; isAdmin: boolean }) {
  const contains = group.leaves.some((leaf) => isActivePath(pathname, leaf.prefix));
  const [open, setOpen] = useState(contains);
  useEffect(() => {
    if (contains) setOpen(true);
  }, [contains]);
  return (
    <div className="mt-3 border-t border-bgw-border pt-3">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
        className="flex w-full items-center justify-between gap-2 rounded-xl px-3 py-2 text-xs font-medium text-bgw-muted transition-colors hover:bg-bgw-elevated hover:text-bgw-ink"
      >
        <span className="flex items-center gap-2.5">
          <SquaresFourIcon size={16} aria-hidden />
          <span>{group.label}</span>
        </span>
        <CaretDownIcon size={14} aria-hidden className={cx("transition-transform", open && "rotate-180")} />
      </button>
      {open ? (
        <ul aria-label={group.label} className="mt-1.5 flex flex-col gap-0.5 pl-2">
          {group.leaves.map((leaf) => {
            const active = isActivePath(pathname, leaf.prefix);
            const Icon = leaf.icon;
            const badge = leafBadge(leaf, counts, active);
            return (
              <li key={leaf.prefix}>
                <div className={cx(
                  "flex items-center gap-1 rounded-lg px-3 py-2 text-xs transition-colors",
                  active
                    ? "bg-bgw-primary-soft font-semibold text-bgw-primary"
                    : "text-bgw-muted hover:bg-bgw-elevated hover:text-bgw-ink",
                )}>
                  <Link to={leaf.to} aria-current={active ? "page" : undefined} className="flex min-w-0 flex-1 items-center gap-2.5">
                    <Icon size={15} weight={active ? "bold" : "regular"} aria-hidden className="shrink-0" />
                    <span className="truncate">{leaf.label}</span>
                  </Link>
                  {providerAdd(leaf, isAdmin)}
                  {badge}
                </div>
              </li>
            );
          })}
        </ul>
      ) : null}
    </div>
  );
}

function CustomizeRow({
  leaf, counts, canShiftUp, canShiftDown, canHide, toggleLabel, toggleIcon: ToggleIcon,
  onShiftUp, onShiftDown, onToggle, onHide,
}: {
  leaf: NavigationLeaf;
  counts: NavCounts;
  canShiftUp: boolean;
  canShiftDown: boolean;
  canHide: boolean;
  toggleLabel: string;
  toggleIcon: PhosphorIcon;
  onShiftUp: () => void;
  onShiftDown: () => void;
  onToggle: () => void;
  onHide: () => void;
}) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id: leaf.prefix });
  const Icon = leaf.icon;
  return (
    <li
      ref={setNodeRef}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      className={cx(
        "flex items-center gap-1 rounded-xl border border-bgw-border bg-bgw-surface px-1.5 py-1",
        isDragging && "relative z-10 opacity-90 shadow-lg",
      )}
    >
      <button
        type="button"
        {...attributes}
        {...listeners}
        aria-label={`Reorder ${leaf.label}`}
        title={`Drag ${leaf.label}`}
        className="flex h-6 w-5 shrink-0 touch-none cursor-grab items-center justify-center text-faint transition-colors hover:text-bgw-ink active:cursor-grabbing"
      >
        <DotsSixVerticalIcon size={14} aria-hidden />
      </button>
      <Icon size={15} aria-hidden className="shrink-0 text-bgw-muted" />
      <span className="min-w-0 flex-1 truncate text-xs font-medium text-bgw-ink">{leaf.label}</span>
      {leafBadge(leaf, counts)}
      <RowAction label={`Move ${leaf.label} up`} disabled={!canShiftUp} onClick={onShiftUp}>
        <ArrowUpIcon size={12} aria-hidden />
      </RowAction>
      <RowAction label={`Move ${leaf.label} down`} disabled={!canShiftDown} onClick={onShiftDown}>
        <ArrowDownIcon size={12} aria-hidden />
      </RowAction>
      <RowAction label={`${toggleLabel}: ${leaf.label}`} onClick={onToggle}>
        <ToggleIcon size={12} aria-hidden />
      </RowAction>
      <RowAction label={`Hide ${leaf.label}`} disabled={!canHide} onClick={onHide}>
        <XIcon size={12} aria-hidden />
      </RowAction>
    </li>
  );
}

function RowAction({ label, disabled, onClick, children }: {
  label: string;
  disabled?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      className="flex h-6 w-5 shrink-0 items-center justify-center rounded-md text-bgw-muted transition-colors hover:bg-bgw-elevated hover:text-bgw-ink disabled:cursor-not-allowed disabled:opacity-30 disabled:hover:bg-transparent disabled:hover:text-bgw-muted"
    >
      {children}
    </button>
  );
}

function CollapsedLinks({ groups, pathname }: { groups: Navigation; pathname: string }) {
  return (
    <div className="flex flex-col gap-1">
      {groups.map((group, index) => (
        <div key={group.label} className={index > 0 ? "mt-2 flex flex-col gap-1 border-t border-bgw-border pt-2" : "flex flex-col gap-1"}>
          {group.leaves.map((leaf) => {
            const active = isActivePath(pathname, leaf.prefix);
            const Icon = leaf.icon;
            return (
              <Link
                key={leaf.prefix}
                to={leaf.to}
                title={leaf.label}
                aria-label={leaf.label}
                aria-current={active ? "page" : undefined}
                className={cx(
                  "mx-auto flex h-10 w-10 items-center justify-center rounded-xl transition-colors",
                  active
                    ? "bg-bgw-primary-soft text-bgw-primary"
                    : "text-bgw-muted hover:bg-bgw-elevated hover:text-bgw-ink",
                )}
              >
                <Icon size={19} weight={active ? "bold" : "regular"} aria-hidden />
              </Link>
            );
          })}
        </div>
      ))}
    </div>
  );
}
