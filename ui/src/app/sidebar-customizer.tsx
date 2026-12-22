import { DndContext, KeyboardSensor, PointerSensor, closestCenter, useSensor, useSensors, type DragEndEvent } from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import {
  ArrowDownIcon, ArrowUpIcon, DotsSixVerticalIcon, PushPinIcon, SquaresFourIcon, XIcon,
  type Icon as PhosphorIcon,
} from "@phosphor-icons/react";
import { useMemo, type ReactNode } from "react";
import { Button } from "../components/ui";
import { cx } from "../lib/cx";
import { defaultGroupFor, ROUTING_GROUP, WORKSPACE_GROUP, type Navigation, type NavigationLeaf } from "./navigation";
import {
  applySidebarPrefs, emptySidebarPrefs, moveSidebarItem, resetSidebarPrefs, sidebarPrefsFrom, withoutPinned,
  type SidebarPrefs,
} from "./sidebar-prefs";

export function SidebarCustomizer({ groups, hidden, prefs, onChange, onDone }: {
  groups: Navigation;
  hidden: NavigationLeaf[];
  prefs: SidebarPrefs;
  onChange: (prefs: SidebarPrefs) => void;
  onDone: () => void;
}) {
  const editableGroupLabels = useMemo(() => withoutPinned(groups).map((group) => group.label), [groups]);
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const leaves = useMemo(() => {
    const map = new Map<string, NavigationLeaf>();
    for (const group of groups) for (const leaf of group.leaves) if (!map.has(leaf.prefix)) map.set(leaf.prefix, leaf);
    return map;
  }, [groups]);

  const workspaceLabel = editableGroupLabels[0] ?? WORKSPACE_GROUP;
  const fallbackSecondaryLabel =
    editableGroupLabels.find((label) => label !== workspaceLabel) ?? ROUTING_GROUP;

  const secondaryTargetFor = (prefix: string): string => {
    const preferred = defaultGroupFor(prefix);
    if (preferred !== workspaceLabel && editableGroupLabels.includes(preferred)) return preferred;
    return fallbackSecondaryLabel;
  };

  const resetAll = () => {
    const defaults = applySidebarPrefs(groups, emptySidebarPrefs());
    resetSidebarPrefs();
    onChange(sidebarPrefsFrom(defaults.groups, defaults.hidden));
  };

  const shift = (groupLabel: string, prefix: string, delta: -1 | 1) => {
    const list = [...(prefs.groups[groupLabel] ?? [])];
    const from = list.indexOf(prefix);
    const to = from + delta;
    if (from < 0 || to < 0 || to >= list.length) return;
    list.splice(to, 0, ...list.splice(from, 1));
    onChange({ ...prefs, groups: { ...prefs.groups, [groupLabel]: list } });
  };

  const placeIn = (fromLabel: string, prefix: string, targetLabel: string) => {
    if (fromLabel === targetLabel) return;
    const sourceList = prefs.groups[fromLabel] ?? [];
    if (!sourceList.includes(prefix)) return;
    if (fromLabel === workspaceLabel && sourceList.length <= 1) return;
    const nextSource = sourceList.filter((item) => item !== prefix);
    const nextTarget = [...(prefs.groups[targetLabel] ?? []).filter((item) => item !== prefix), prefix];
    const nextGroups: Record<string, string[]> = { ...prefs.groups, [targetLabel]: nextTarget };
    if (nextSource.length > 0) nextGroups[fromLabel] = nextSource;
    else delete nextGroups[fromLabel];
    onChange({ ...prefs, groups: nextGroups });
  };

  const hideLeaf = (groupLabel: string, prefix: string) => {
    if (groupLabel === workspaceLabel && (prefs.groups[workspaceLabel]?.length ?? 0) <= 1) return;
    const nextGroups: Record<string, string[]> = {};
    for (const [label, list] of Object.entries(prefs.groups)) {
      const filtered = list.filter((item) => item !== prefix);
      if (filtered.length > 0) nextGroups[label] = filtered;
    }
    onChange({
      groups: nextGroups,
      hidden: [...prefs.hidden.filter((item) => item !== prefix), prefix],
    });
  };

  const showLeaf = (prefix: string) => {
    const targetLabel = secondaryTargetFor(prefix);
    const nextTarget = [...(prefs.groups[targetLabel] ?? []).filter((item) => item !== prefix), prefix];
    onChange({
      groups: { ...prefs.groups, [targetLabel]: nextTarget },
      hidden: prefs.hidden.filter((item) => item !== prefix),
    });
  };

  const onDragEnd = ({ active, over }: DragEndEvent) => {
    if (!over || active.id === over.id) return;
    onChange(moveSidebarItem(prefs, String(active.id), String(over.id), editableGroupLabels));
  };

  return (
    <>
      <div className="mb-3 flex items-center justify-between gap-1.5">
        <Button onClick={resetAll}>Reset</Button>
        <Button variant="primary" onClick={onDone}>Done</Button>
      </div>
      <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd}>
        <div className="flex flex-col gap-3">
          {editableGroupLabels.map((groupLabel, groupIndex) => {
            const groupPrefixes = prefs.groups[groupLabel] ?? [];
            const groupLeaves = groupPrefixes
              .map((prefix) => leaves.get(prefix))
              .filter((leaf): leaf is NavigationLeaf => Boolean(leaf));
            if (groupLeaves.length === 0) return null;
            const isWorkspace = groupLabel === workspaceLabel;
            return (
              <div key={groupLabel} className={groupIndex > 0 ? "pt-2" : undefined}>
                <div className="flex items-center justify-between px-3 pb-1.5">
                  <span className=" text-caption text-bgw-muted">{groupLabel}</span>
                  <span className="font-mono text-caption tabular-nums text-faint">{groupLeaves.length}</span>
                </div>
                <SortableContext items={groupPrefixes} strategy={verticalListSortingStrategy}>
                  <ul aria-label={`Customize ${groupLabel}`} className="flex flex-col gap-1">
                    {groupLeaves.map((leaf, index) => {
                      const moveTarget = isWorkspace ? secondaryTargetFor(leaf.prefix) : workspaceLabel;
                      return (
                        <CustomizeRow
                          key={leaf.prefix}
                          leaf={leaf}
                            canShiftUp={index > 0}
                          canShiftDown={index < groupLeaves.length - 1}
                          canHide={!isWorkspace || groupLeaves.length > 1}
                          toggleLabel={isWorkspace ? `Move to ${moveTarget}` : `Pin to ${workspaceLabel}`}
                          toggleIcon={isWorkspace ? SquaresFourIcon : PushPinIcon}
                          onShiftUp={() => shift(groupLabel, leaf.prefix, -1)}
                          onShiftDown={() => shift(groupLabel, leaf.prefix, 1)}
                          onToggle={() => placeIn(groupLabel, leaf.prefix, moveTarget)}
                          onHide={() => hideLeaf(groupLabel, leaf.prefix)}
                        />
                      );
                    })}
                  </ul>
                </SortableContext>
              </div>
            );
          })}
          {hidden.length > 0 ? (
            <div className="pt-2">
              <div className="px-3 pb-1.5 text-caption text-bgw-muted">
                Hidden ({hidden.length})
              </div>
              <ul aria-label="Hidden items" className="flex flex-col gap-0.5">
                {hidden.map((leaf) => {
                  const Icon = leaf.icon;
                  return (
                    <li key={leaf.prefix} className="flex items-center gap-2 rounded-lg px-2 py-1.5">
                      <Icon size={14} aria-hidden className="shrink-0 text-faint" />
                      <span className="min-w-0 flex-1 truncate text-caption text-bgw-muted line-through">{leaf.label}</span>
                      <button
                        type="button"
                        onClick={() => showLeaf(leaf.prefix)}
                        title={`Show ${leaf.label}`}
                        aria-label={`Show ${leaf.label}`}
                        className="shrink-0 rounded-md border border-bgw-border px-1.5 py-0.5 text-caption font-medium text-bgw-muted transition-colors hover:bg-bgw-elevated hover:text-bgw-ink"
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
  );
}

function CustomizeRow({
  leaf, canShiftUp, canShiftDown, canHide, toggleLabel, toggleIcon: ToggleIcon,
  onShiftUp, onShiftDown, onToggle, onHide,
}: {
  leaf: NavigationLeaf;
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
      <span className="min-w-0 flex-1 truncate text-caption font-medium text-bgw-ink">{leaf.label}</span>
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
