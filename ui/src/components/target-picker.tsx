import { useMemo, useState } from "react";
import {
  Brain,
  CaretDown,
  CaretUp,
  Check,
  GitBranch,
  Leaf,
  MagnifyingGlass,
  Plus,
  Tag,
} from "@phosphor-icons/react";
import { Button, Input } from "./ui";
import { cx } from "../lib/cx";
import { canonicalSlug } from "../lib/model-name";
import type { Alias, Combo, Model } from "../lib/api";
import type { FreeModel } from "../lib/free-mode";

export type TargetCategory = "models" | "combos" | "aliases" | "free";

export type TargetClassification = {
  kind: "provider" | "combo" | "alias" | "free";
  label: string;
};

export function classifyTarget(
  ref: string,
  comboSlugs: Set<string>,
  aliasSlugs: Set<string>,
): TargetClassification {
  const trimmed = ref.trim();
  const lower = trimmed.toLowerCase();
  if (lower === "free" || lower.startsWith("free:") || lower.startsWith("free/")) {
    return { kind: "free", label: "free pool" };
  }
  if (lower.startsWith("combo:") || comboSlugs.has(canonicalSlug(trimmed))) {
    return { kind: "combo", label: "nested combo" };
  }
  if (aliasSlugs.has(canonicalSlug(trimmed))) {
    return { kind: "alias", label: "alias" };
  }
  return { kind: "provider", label: "provider model" };
}

type PickerOption = {
  ref: string;
  subtitle: string;
  badge: string;
};

const CATEGORIES: Array<{
  id: TargetCategory;
  title: string;
  subtitle: string;
  icon: typeof Brain;
}> = [
  {
    id: "models",
    title: "Provider models",
    subtitle: "Direct model IDs",
    icon: Brain,
  },
  {
    id: "combos",
    title: "Combos",
    subtitle: "Nested routing chains",
    icon: GitBranch,
  },
  {
    id: "aliases",
    title: "Aliases",
    subtitle: "Logical model pointers",
    icon: Tag,
  },
  {
    id: "free",
    title: "Free pool",
    subtitle: "Zero-cost fallback tier",
    icon: Leaf,
  },
];

export type TargetPickerProps = {
  mode: "multi" | "single";
  selected: string[];
  onSelect: (ref: string) => void;
  models: Model[];
  combos: Combo[];
  aliases: Alias[];
  freeModels: FreeModel[];
  excludeCombo?: string;
  excludeAlias?: string;
  defaultOpen?: boolean;
  triggerLabel?: string;
  disabled?: boolean;
};

export function TargetPicker({
  mode,
  selected,
  onSelect,
  models,
  combos,
  aliases,
  freeModels,
  excludeCombo,
  excludeAlias,
  defaultOpen = true,
  triggerLabel = "Add target",
  disabled = false,
}: TargetPickerProps) {
  const [open, setOpen] = useState(defaultOpen);
  const [category, setCategory] = useState<TargetCategory>("models");
  const [query, setQuery] = useState("");
  const [customRef, setCustomRef] = useState("");

  const excludeComboSlug = excludeCombo ? canonicalSlug(excludeCombo) : "";
  const excludeAliasSlug = excludeAlias ? canonicalSlug(excludeAlias) : "";

  const options = useMemo<PickerOption[]>(() => {
    const needle = query.trim().toLowerCase();
    let list: PickerOption[] = [];

    if (category === "models") {
      list = [...models]
        .sort((a, b) => a.ref.localeCompare(b.ref))
        .map((model) => ({
          ref: model.ref,
          subtitle: model.display && model.display !== model.ref ? model.display : model.id,
          badge: model.provider,
        }));
    } else if (category === "combos") {
      list = [...combos]
        .filter((combo) => canonicalSlug(combo.name) !== excludeComboSlug)
        .sort((a, b) => a.name.localeCompare(b.name))
        .map((combo) => ({
          ref: `combo:${combo.name}`,
          subtitle: `${combo.models.length} candidate${combo.models.length === 1 ? "" : "s"}`,
          badge: combo.strategy ?? "fallback",
        }));
    } else if (category === "aliases") {
      list = [...aliases]
        .filter((alias) => canonicalSlug(alias.alias) !== excludeAliasSlug)
        .sort((a, b) => a.alias.localeCompare(b.alias))
        .map((alias) => ({
          ref: alias.alias,
          subtitle: `→ ${alias.target}`,
          badge: "alias",
        }));
    } else {
      const seen = new Set<string>(["free"]);
      list = [
        {
          ref: "free",
          subtitle: "Entire active free-mode pool",
          badge: "free-tier",
        },
      ];
      for (const item of freeModels) {
        if (!item.enabled) continue;
        const modelOnly = `free/${item.model}`;
        if (!seen.has(modelOnly)) {
          seen.add(modelOnly);
          list.push({
            ref: modelOnly,
            subtitle: `${item.provider} free pool`,
            badge: "free-tier",
          });
        }
        const pinned = `free:${item.provider}/${item.model}`;
        if (!seen.has(pinned)) {
          seen.add(pinned);
          list.push({
            ref: pinned,
            subtitle: `Pinned to ${item.provider}`,
            badge: item.provider,
          });
        }
      }
    }

    if (needle === "") return list;
    return list.filter(
      (item) =>
        item.ref.toLowerCase().includes(needle) ||
        item.subtitle.toLowerCase().includes(needle) ||
        item.badge.toLowerCase().includes(needle),
    );
  }, [category, query, models, combos, aliases, freeModels, excludeComboSlug, excludeAliasSlug]);

  const addCustom = () => {
    const trimmed = customRef.trim();
    if (trimmed === "" || disabled) return;
    onSelect(trimmed);
    setCustomRef("");
  };

  return (
    <div className="flex min-w-0 flex-col gap-2.5">
      <button
        type="button"
        disabled={disabled}
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
        className={cx(
          "flex w-full items-center justify-between gap-2 rounded-xl border px-3.5 py-2.5 text-left text-caption font-semibold transition-colors",
          open
            ? "border-bgw-primary bg-bgw-surface text-bgw-ink"
            : "border-bgw-border bg-bgw-surface text-bgw-ink hover:border-bgw-strong",
        )}
      >
        <span className="flex items-center gap-2">
          <Plus size={14} weight="bold" aria-hidden className="text-bgw-primary" />
          {triggerLabel}
        </span>
        {open ? (
          <CaretUp size={14} aria-hidden className="text-bgw-muted" />
        ) : (
          <CaretDown size={14} aria-hidden className="text-bgw-muted" />
        )}
      </button>

      {open ? (
        <div className="flex flex-col gap-3 rounded-xl border border-bgw-border bg-bgw-surface p-3 shadow-[0_2px_8px_rgba(0,0,0,0.04)]">
          <div className="grid grid-cols-2 gap-2" role="tablist" aria-label="Target categories">
            {CATEGORIES.map((entry) => {
              const Icon = entry.icon;
              const active = category === entry.id;
              return (
                <button
                  key={entry.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  disabled={disabled}
                  onClick={() => setCategory(entry.id)}
                  className={cx(
                    "flex items-start gap-2.5 rounded-lg border px-2.5 py-2 text-left transition-colors",
                    active
                      ? "border-bgw-primary bg-bgw-primary-soft/50"
                      : "border-transparent bg-bgw-elevated/60 hover:border-bgw-border",
                  )}
                >
                  <Icon
                    size={16}
                    aria-hidden
                    className={cx(
                      "mt-0.5 shrink-0",
                      entry.id === "free"
                        ? "text-bgw-sage"
                        : active
                          ? "text-bgw-primary"
                          : "text-bgw-muted",
                    )}
                  />
                  <span className="min-w-0">
                    <span className="block text-caption font-semibold text-bgw-ink">
                      {entry.title}
                    </span>
                    <span className="block text-caption leading-snug text-bgw-muted">
                      {entry.subtitle}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>

          <div className="relative">
            <MagnifyingGlass
              size={14}
              aria-hidden
              className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-bgw-muted"
            />
            <input
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={`Filter ${CATEGORIES.find((c) => c.id === category)?.title.toLowerCase() ?? "targets"}…`}
              aria-label="Filter targets"
              disabled={disabled}
              className="w-full rounded-lg border border-bgw-border bg-bgw-elevated/50 py-1.5 pl-8 pr-3 text-caption text-bgw-ink placeholder:text-bgw-muted focus:border-bgw-primary focus:outline-none"
            />
          </div>

          <div className="max-h-48 overflow-y-auto rounded-lg border border-bgw-border bg-bgw-surface">
            {options.length === 0 ? (
              <p className="px-3 py-5 text-center text-caption text-bgw-muted">
                No matching targets in this category.
              </p>
            ) : (
              <ul className="divide-y divide-bgw-border">
                {options.map((option) => {
                  const slot = selected.indexOf(option.ref);
                  const picked = slot >= 0;
                  return (
                    <li key={option.ref}>
                      <button
                        type="button"
                        disabled={disabled}
                        aria-pressed={picked}
                        onClick={() => onSelect(option.ref)}
                        className={cx(
                          "flex w-full items-center gap-2 px-3 py-2 text-left text-caption transition-colors",
                          picked ? "bg-bgw-primary-soft/50" : "hover:bg-bgw-elevated",
                        )}
                      >
                        {mode === "multi" && picked ? (
                          <span className="shrink-0 rounded bg-bgw-primary px-1.5 py-0.5 font-mono text-caption font-semibold text-bgw-on-primary">
                            #{slot + 1}
                          </span>
                        ) : null}
                        <span className="min-w-0 flex-1">
                          <span
                            className="block truncate font-mono text-caption text-bgw-ink"
                            title={option.ref}
                          >
                            {option.ref}
                          </span>
                          <span className="block truncate text-caption text-bgw-muted">
                            {option.subtitle}
                          </span>
                        </span>
                        <span
                          className={cx(
                            "shrink-0 rounded px-1.5 py-0.5 font-mono text-caption",
                            option.badge === "free-tier"
                              ? "bg-bgw-sage-soft text-bgw-sage"
                              : "bg-bgw-subtle text-bgw-muted",
                          )}
                        >
                          {option.badge}
                        </span>
                        {picked ? (
                          <Check
                            size={14}
                            weight="bold"
                            aria-hidden
                            className="shrink-0 text-bgw-primary"
                          />
                        ) : (
                          <Plus size={12} aria-hidden className="shrink-0 text-bgw-muted" />
                        )}
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <div className="min-w-[160px] flex-1">
              <Input
                value={customRef}
                onChange={setCustomRef}
                placeholder="provider/model, combo:name, or free/model"
                ariaLabel="custom target reference"
                disabled={disabled}
              />
            </div>
            <Button
              size="sm"
              variant="secondary"
              onClick={addCustom}
              disabled={disabled || customRef.trim() === ""}
            >
              <Plus size={12} aria-hidden />
              Add ref
            </Button>
          </div>
        </div>
      ) : null}
    </div>
  );
}
