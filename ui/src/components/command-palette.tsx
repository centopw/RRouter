import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";
import { useDialogFocus } from "./use-dialog-focus";
import * as Dialog from "@radix-ui/react-dialog";
import { MagnifyingGlassIcon } from "@phosphor-icons/react";
import { useNavigate } from "react-router-dom";
import { cx } from "../lib/cx";
import { type Navigation } from "../app/navigation";
import { useGlobalSearch } from "../app/use-global-search";

export type PaletteEntry = {
  id: string;
  section: string;
  label: string;
  hint?: string;
  icon?: ReactNode;
  monoLabel?: boolean;
  monoHint?: boolean;
  run: () => void;
};

export function CommandPalette({
  open,
  onClose,
  groups,
  isAdmin,
}: {
  open: boolean;
  onClose: () => void;
  groups: Navigation;
  isAdmin: boolean;
}) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const navigate = useNavigate();
  const listboxId = useId();
  const focus = useDialogFocus();
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (open) {
      setQuery("");
      setActiveIndex(0);
    }
  }, [open]);

  const go = useCallback(
    (path: string) => {
      navigate(path);
      onClose();
    },
    [navigate, onClose],
  );

  const results = useGlobalSearch({
    query,
    open,
    groups,
    isAdmin,
    onNavigate: go,
  });

  const clampedIndex =
    results.all.length === 0 ? -1 : Math.min(Math.max(0, activeIndex), results.all.length - 1);
  const activeEntry = clampedIndex >= 0 ? results.all[clampedIndex] : undefined;
  const optionId = useCallback(
    (id: string) => `${listboxId}-opt-${id.replace(/[^a-zA-Z0-9_-]/g, "-")}`,
    [listboxId],
  );

  useEffect(() => {
    if (!open || !activeEntry) return;
    const el = listRef.current?.querySelector<HTMLElement>(`#${CSS.escape(optionId(activeEntry.id))}`);
    el?.scrollIntoView({ block: "nearest" });
  }, [open, clampedIndex, activeEntry, optionId]);

  const onInputKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    const count = results.all.length;
    if (count === 0) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIndex((prev) => Math.min(count - 1, prev + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIndex((prev) => Math.max(0, prev - 1));
    } else if (e.key === "Home") {
      e.preventDefault();
      setActiveIndex(0);
    } else if (e.key === "End") {
      e.preventDefault();
      setActiveIndex(count - 1);
    } else if (e.key === "Enter") {
      if (activeEntry) {
        e.preventDefault();
        activeEntry.run();
      }
    }
  };

  let runningIndex = 0;

  return (
    <Dialog.Root
      open={open}
      onOpenChange={(next) => {
        if (!next) onClose();
      }}
    >
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-[var(--z-command)] bg-[var(--color-scrim-modal)]" />
        <Dialog.Content {...focus} className="dialog-panel fixed left-1/2 top-[14vh] z-[var(--z-command)] w-full max-w-xl -translate-x-1/2 overflow-hidden rounded-xl border border-line-strong bg-surface shadow-[var(--shadow-modal)] focus:outline-none">
          <Dialog.Title className="sr-only">Command palette</Dialog.Title>
          <Dialog.Description className="sr-only">
            Run quick actions or jump to a dashboard page, model, provider, API key, or trace.
          </Dialog.Description>
          <div className="relative border-b border-line">
            <MagnifyingGlassIcon size={17} aria-hidden className="pointer-events-none absolute left-4 top-1/2 -translate-y-1/2 text-muted" />
            <input
              role="combobox"
              aria-expanded={open}
              aria-controls={listboxId}
              aria-autocomplete="list"
              aria-activedescendant={activeEntry ? optionId(activeEntry.id) : undefined}
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setActiveIndex(0);
              }}
              onKeyDown={onInputKeyDown}
              placeholder="Search models, providers, keys, or trace IDs..."
              aria-label="Search actions, pages, models, providers, keys, and trace IDs"
              className="h-12 w-full bg-transparent pl-11 pr-4 text-base text-fg placeholder:text-faint focus:outline-none"
            />
          </div>
          <div
            ref={listRef}
            id={listboxId}
            role="listbox"
            aria-label="Command results"
            className="max-h-[50vh] overflow-y-auto p-2"
          >
            {results.sections.map((section) => (
              <PaletteSection key={section.title} title={section.title}>
                {section.items.map((item) => {
                  const idx = runningIndex++;
                  return (
                    <PaletteResultItem
                      key={item.id}
                      id={optionId(item.id)}
                      item={item}
                      active={idx === clampedIndex}
                      monoLabel={item.monoLabel}
                      monoHint={item.monoHint}
                      onHover={() => setActiveIndex(idx)}
                      onSelect={item.run}
                    />
                  );
                })}
              </PaletteSection>
            ))}
            {results.all.length === 0 ? (
              <div className="px-3 py-6 text-center text-sm text-muted">No matches</div>
            ) : null}
          </div>
          <div className="flex items-center justify-between border-t border-line bg-surface-2 px-3 py-1.5 text-caption text-faint">
            <span>↑↓ navigate · Home/End jump · ↵ run</span>
            <span>Esc close</span>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

export function PaletteSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="mb-1">
      <div className="px-2 py-1 font-mono text-[10px] uppercase tracking-wider text-muted">{title}</div>
      {children}
    </div>
  );
}

export function PaletteResultItem({
  id,
  item,
  active,
  monoLabel = false,
  monoHint = false,
  onHover,
  onSelect,
}: {
  id: string;
  item: PaletteEntry;
  active: boolean;
  monoLabel?: boolean;
  monoHint?: boolean;
  onHover: () => void;
  onSelect: () => void;
}) {
  return (
    <button
      id={id}
      type="button"
      role="option"
      aria-selected={active}
      onMouseEnter={onHover}
      onClick={onSelect}
      className={cx(
        "flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-left text-sm transition-colors",
        active ? "bg-[var(--color-selected)] font-semibold text-[var(--color-accent)]" : "text-muted hover:bg-surface-2 hover:text-fg",
      )}
    >
      {monoLabel ? (
        <span className="truncate font-mono text-small">{item.label}</span>
      ) : (
        <span className="flex min-w-0 items-center gap-2.5">
          {item.icon ? <span className="shrink-0">{item.icon}</span> : null}
          <span className="truncate">{item.label}</span>
        </span>
      )}
      {item.hint ? (
        <span className={cx("shrink-0 text-caption text-faint", monoHint && "font-mono")}>
          {item.hint}
        </span>
      ) : null}
    </button>
  );
}
