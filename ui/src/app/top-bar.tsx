import {
  CopyIcon,
  GearSixIcon,
  MagnifyingGlassIcon,
  MoonIcon,
  PlusIcon,
  PulseIcon,
  SunIcon,
  TerminalWindowIcon,
  XIcon,
} from "@phosphor-icons/react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { useCopy } from "../components/atoms/useCopy";
import { PaletteResultItem, PaletteSection, type PaletteEntry } from "../components/command-palette";
import { useAppearance } from "../lib/appearance";
import { useConnections, useKeys, useModels } from "../lib/queries";
import { isActivePath, paletteDestinations, type Navigation } from "./navigation";
import { PINNED_PREFIX } from "./sidebar-prefs";

const PAGE_LIMIT = 8;

function traceCandidate(value: string) {
  const query = value.trim();
  if (!query) return null;
  if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(query)) return query;
  if (/^[0-9a-f]{16,64}$/i.test(query) && /\d/.test(query)) return query;
  return null;
}

export function TopBar({ isAdmin, groups }: { isAdmin: boolean; groups: Navigation }) {
  const navigate = useNavigate();
  const { pathname } = useLocation();
  const { theme, setTheme } = useAppearance();
  const settingsTo = groups.flatMap((group) => group.leaves).find((leaf) => leaf.prefix === PINNED_PREFIX)?.to ?? PINNED_PREFIX;
  const settingsActive = isActivePath(pathname, PINNED_PREFIX);
  const [copied, copy] = useCopy();
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const listboxId = useId();
  const trimmed = query.trim();
  const destinations = useMemo(() => paletteDestinations(groups), [groups]);
  const models = useModels(open);
  const connections = useConnections(open && trimmed.length > 0);
  const keys = useKeys(open && isAdmin);
  const origin = window.location.origin;
  const endpoint = origin + "/v1";
  const host = origin.replace(/^https?:\/\//, "");
  const label = copied === endpoint ? "Copied!" : host + "/v1";
  const dark = theme === "dark";

  const go = useCallback(
    (path: string) => {
      navigate(path);
      setOpen(false);
      setQuery("");
      setActiveIndex(0);
      inputRef.current?.blur();
    },
    [navigate],
  );

  const sections = useMemo(() => {
    const q = trimmed.toLowerCase();
    const groupsOut: Array<{ title: string; items: PaletteEntry[] }> = [];
    const add = (title: string, items: PaletteEntry[]) => {
      if (items.length > 0) groupsOut.push({ title, items });
    };

    const pageHits = destinations
      .filter(
        (page) =>
          !q ||
          page.label.toLowerCase().includes(q) ||
          page.group.toLowerCase().includes(q) ||
          page.to.toLowerCase().includes(q),
      )
      .slice(0, q ? 12 : PAGE_LIMIT);
    const pageGroups: Array<{ title: string; items: PaletteEntry[] }> = [];
    for (const page of pageHits) {
      const entry: PaletteEntry = {
        id: `page-${page.to}`,
        section: page.group,
        label: page.label,
        hint: page.to,
        icon: <page.icon size={17} weight="regular" aria-hidden />,
        run: () => go(page.to),
      };
      const group = pageGroups.find((candidate) => candidate.title === page.group);
      if (group) group.items.push(entry);
      else pageGroups.push({ title: page.group, items: [entry] });
    }
    for (const group of pageGroups) add(group.title, group.items);

    add(
      "Models",
      q
        ? (models.data ?? [])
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
              run: () => go(`/models?q=${encodeURIComponent(model.ref)}`),
            }))
        : [],
    );

    add(
      "Connections",
      q
        ? (connections.data ?? [])
            .filter((connection) =>
              [connection.name, connection.provider, connection.email].some(
                (value) => value?.toLowerCase().includes(q) ?? false,
              ),
            )
            .slice(0, 5)
            .map((connection) => ({
              id: `connection-${connection.id}`,
              section: "Connections",
              label: connection.name?.trim() || connection.email || connection.provider,
              hint: connection.provider,
              icon: <PlusIcon size={17} weight="regular" aria-hidden />,
              run: () => go(`/providers?q=${encodeURIComponent(trimmed)}`),
            }))
        : [],
    );

    add(
      "API keys",
      q && isAdmin
        ? (keys.data ?? [])
            .filter((key) => (key.name?.toLowerCase().includes(q) ?? false) || key.id.toLowerCase().includes(q))
            .slice(0, 5)
            .map((key) => ({
              id: `key-${key.id}`,
              section: "API keys",
              label: key.name?.trim() || key.id,
              hint: key.scope,
              run: () => go("/access/keys"),
            }))
        : [],
    );

    const trace = traceCandidate(query);
    add(
      "Trace",
      trace
        ? [
            {
              id: `trace-${trace}`,
              section: "Trace",
              label: trace,
              hint: "Open in Activity",
              icon: <PulseIcon size={17} weight="regular" aria-hidden />,
              run: () => go(`/activity?q=${encodeURIComponent(trace)}`),
            },
          ]
        : [],
    );

    return { sections: groupsOut, all: groupsOut.flatMap((section) => section.items) };
  }, [destinations, trimmed, query, models.data, connections.data, keys.data, isAdmin, go]);

  const clampedIndex =
    sections.all.length === 0 ? -1 : Math.min(Math.max(0, activeIndex), sections.all.length - 1);
  const activeEntry = clampedIndex >= 0 ? sections.all[clampedIndex] : undefined;
  const optionId = useCallback(
    (id: string) => `${listboxId}-opt-${id.replace(/[^a-zA-Z0-9_-]/g, "-")}`,
    [listboxId],
  );

  useEffect(() => {
    if (!open || !activeEntry) return;
    const el = listRef.current?.querySelector<HTMLElement>(`#${CSS.escape(optionId(activeEntry.id))}`);
    el?.scrollIntoView({ block: "nearest" });
  }, [open, clampedIndex, activeEntry, optionId]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (e.target instanceof Node && wrapRef.current?.contains(e.target)) return;
      setOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, [open]);

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    const count = sections.all.length;
    if (e.key === "Escape") {
      e.preventDefault();
      setOpen(false);
      setQuery("");
      setActiveIndex(0);
      inputRef.current?.blur();
      return;
    }
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (!open) {
        setOpen(true);
        return;
      }
      if (count === 0) return;
      setActiveIndex((prev) =>
        e.key === "ArrowDown" ? Math.min(count - 1, prev + 1) : Math.max(0, prev - 1),
      );
      return;
    }
    if (e.key === "Enter" && open && activeEntry) {
      e.preventDefault();
      activeEntry.run();
    }
  };

  let runningIndex = 0;

  return (
    <header className="sticky top-0 z-20 hidden h-14 shrink-0 items-center justify-between gap-4 border-b border-bgw-border bg-bgw-surface/95 px-6 backdrop-blur min-[1024px]:flex lg:px-8">
      <div className="flex min-w-0 flex-1 justify-center">
        <div ref={wrapRef} className="relative w-full max-w-2xl">
          <MagnifyingGlassIcon
            size={16}
            aria-hidden
            className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2 text-bgw-muted"
          />
          <input
            ref={inputRef}
            data-topbar-search
            type="search"
            role="combobox"
            aria-expanded={open}
            aria-controls={listboxId}
            aria-autocomplete="list"
            aria-activedescendant={open && activeEntry ? optionId(activeEntry.id) : undefined}
            aria-label="Search pages, models, providers, keys, or trace IDs"
            placeholder="Search models, providers, keys, or trace IDs..."
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActiveIndex(0);
              setOpen(true);
            }}
            onFocus={() => setOpen(true)}
            onKeyDown={onKeyDown}
            className="h-8 w-full rounded-lg border border-bgw-border bg-bgw-elevated pl-10 pr-14 text-xs text-bgw-ink placeholder-bgw-muted transition-colors focus:border-bgw-primary focus:bg-bgw-surface focus:outline-none [&::-webkit-search-cancel-button]:appearance-none"
          />
          {query ? (
            <button
              type="button"
              aria-label="Clear search"
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => {
                setQuery("");
                setActiveIndex(0);
                inputRef.current?.focus();
              }}
              className="absolute right-2 top-1/2 flex size-6 -translate-y-1/2 items-center justify-center rounded-md text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink"
            >
              <XIcon size={14} aria-hidden />
            </button>
          ) : !open ? (
            <kbd className="pointer-events-none absolute right-2.5 top-1/2 -translate-y-1/2 rounded border border-bgw-border bg-bgw-surface px-1.5 py-0.5 font-mono text-[10px] text-bgw-muted">
              ⌘K
            </kbd>
          ) : null}
          {open ? (
            <div
              ref={listRef}
              id={listboxId}
              role="listbox"
              aria-label="Search results"
              className="absolute left-0 right-0 top-full z-50 mt-2 max-h-[70vh] overflow-y-auto rounded-2xl border border-bgw-border bg-bgw-surface p-2 shadow-lg"
            >
              {sections.sections.map((section) => (
                <PaletteSection key={section.title} title={section.title}>
                  {section.items.map((item) => {
                    const idx = runningIndex++;
                    return (
                      <PaletteResultItem
                        key={item.id}
                        id={optionId(item.id)}
                        item={item}
                        active={idx === clampedIndex}
                        monoLabel={section.title === "Models" || section.title === "Trace"}
                        monoHint={section.title !== "Models" && section.title !== "Trace"}
                        onHover={() => setActiveIndex(idx)}
                        onSelect={item.run}
                      />
                    );
                  })}
                </PaletteSection>
              ))}
              {sections.all.length === 0 ? (
                <div className="px-3 py-6 text-center text-sm text-bgw-muted">No matches</div>
              ) : null}
            </div>
          ) : null}
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        <button
          type="button"
          onClick={() => copy(endpoint)}
          title={"Copy " + endpoint}
          aria-label="Copy API endpoint"
          className="hidden h-8 items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 font-mono text-[11px] text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink sm:inline-flex"
        >
          <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-[var(--color-pos)]" />
          <span className="tabular-nums">{label}</span>
          <CopyIcon size={13} aria-hidden className="shrink-0" />
        </button>
        <Link
          to={isAdmin ? "/playground/chat" : "/playground"}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 text-xs font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle"
        >
          <TerminalWindowIcon size={15} aria-hidden />
          <span className="hidden sm:inline">Playground</span>
        </Link>
        {isAdmin ? (
          <button
            type="button"
            onClick={() => navigate("/providers?add=1")}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-bgw-primary px-3 text-xs font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover"
          >
            <PlusIcon size={15} aria-hidden />
            <span className="hidden sm:inline">Add provider</span>
          </button>
        ) : null}
        <button
          type="button"
          onClick={() => setTheme(dark ? "light" : "dark")}
          aria-label={dark ? "Switch to light theme" : "Switch to dark theme"}
          title={dark ? "Switch to light theme" : "Switch to dark theme"}
          className="flex h-8 w-8 items-center justify-center rounded-lg border border-bgw-border bg-bgw-elevated text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink"
        >
          {dark ? <SunIcon size={16} aria-hidden /> : <MoonIcon size={16} aria-hidden />}
        </button>
        <Link
          to={settingsTo}
          title="Settings"
          aria-label="Settings"
          aria-current={settingsActive ? "page" : undefined}
          className={
            settingsActive
              ? "flex h-8 w-8 items-center justify-center rounded-lg border border-bgw-primary bg-bgw-primary-soft text-bgw-primary ring-1 ring-bgw-primary transition-colors"
              : "flex h-8 w-8 items-center justify-center rounded-lg border border-bgw-border bg-bgw-elevated text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink"
          }
        >
          <GearSixIcon size={16} aria-hidden />
        </Link>
      </div>
    </header>
  );
}
