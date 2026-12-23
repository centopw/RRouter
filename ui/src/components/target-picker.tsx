import { useMemo, useState } from "react";
import { CheckIcon, GitBranchIcon, LeafIcon, PlusIcon, TagIcon } from "@phosphor-icons/react";
import { Button, Input, SearchField, Segmented, cx } from "./ui";
import { canonicalSlug } from "../lib/model-name";
import { ProviderLogo } from "./provider-icon";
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

export type TargetParts = { name: string; detail: string };

export function targetParts(ref: string, classification: TargetClassification): TargetParts {
  const trimmed = ref.trim();
  if (classification.kind === "combo") {
    return { name: trimmed.replace(/^combo:/i, ""), detail: "nested combo" };
  }
  if (classification.kind === "alias") {
    return { name: trimmed, detail: "alias" };
  }
  if (classification.kind === "free") {
    const lower = trimmed.toLowerCase();
    if (lower === "free") return { name: "Free pool", detail: "every enabled free account" };
    const rest = trimmed.replace(/^free[:/]/i, "");
    if (lower.startsWith("free:")) {
      const cut = rest.indexOf("/");
      if (cut <= 0) return { name: rest, detail: "pinned free target" };
      return { name: rest.slice(cut + 1), detail: `free, pinned to ${rest.slice(0, cut)}` };
    }
    return { name: rest, detail: "free pool" };
  }
  const cut = trimmed.indexOf("/");
  if (cut <= 0) return { name: trimmed, detail: "model" };
  return { name: trimmed.slice(cut + 1), detail: trimmed.slice(0, cut) };
}

export function TargetMark({
  targetRef,
  classification,
  size = 34,
}: {
  targetRef: string;
  classification: TargetClassification;
  size?: number;
}) {
  if (classification.kind === "provider") {
    const provider = targetRef.trim().split("/")[0] ?? "";
    return <ProviderLogo provider={provider} size={size} />;
  }
  const Icon = classification.kind === "combo" ? GitBranchIcon : classification.kind === "alias" ? TagIcon : LeafIcon;
  return (
    <span
      className={cx(
        "grid shrink-0 place-items-center rounded-xl",
        classification.kind === "free" ? "bg-bgw-sage-soft text-bgw-sage" : "bg-surface-3 text-muted",
      )}
      style={{ width: size, height: size }}
    >
      <Icon size={Math.round(size * 0.47)} aria-hidden />
    </span>
  );
}

const STRATEGY_TEXT: Record<string, string> = {
  fallback: "fallback",
  round_robin: "round robin",
  smart: "smart",
};

const CATEGORIES: ReadonlyArray<{ id: TargetCategory; label: string }> = [
  { id: "models", label: "Models" },
  { id: "combos", label: "Combos" },
  { id: "aliases", label: "Aliases" },
  { id: "free", label: "Free" },
];

type PickerOption = {
  ref: string;
  name: string;
  detail: string;
  kind: TargetClassification["kind"];
};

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
  const [customOpen, setCustomOpen] = useState(false);
  const [customRef, setCustomRef] = useState("");

  const excludeComboSlug = excludeCombo ? canonicalSlug(excludeCombo) : "";
  const excludeAliasSlug = excludeAlias ? canonicalSlug(excludeAlias) : "";

  const catalogue = useMemo<Record<TargetCategory, PickerOption[]>>(() => {
    const providerModels = [...models]
      .sort((a, b) => a.ref.localeCompare(b.ref))
      .map((model) => {
        const parts = targetParts(model.ref, { kind: "provider", label: "" });
        const display = model.display && model.display !== parts.name ? ` · ${model.display}` : "";
        return {
          ref: model.ref,
          name: parts.name,
          detail: `${parts.detail}${display}`,
          kind: "provider" as const,
        };
      });

    const comboOptions = [...combos]
      .filter((combo) => canonicalSlug(combo.name) !== excludeComboSlug)
      .sort((a, b) => a.name.localeCompare(b.name))
      .map((combo) => ({
        ref: `combo:${combo.name}`,
        name: combo.name,
        detail: `${combo.models.length} ${combo.models.length === 1 ? "model" : "models"}, ${STRATEGY_TEXT[combo.strategy ?? "fallback"] ?? "fallback"}`,
        kind: "combo" as const,
      }));

    const aliasOptions = [...aliases]
      .filter((alias) => canonicalSlug(alias.alias) !== excludeAliasSlug)
      .sort((a, b) => a.alias.localeCompare(b.alias))
      .map((alias) => ({
        ref: alias.alias,
        name: alias.alias,
        detail: `goes to ${alias.target}`,
        kind: "alias" as const,
      }));

    const freeOptions: PickerOption[] = [
      {
        ref: "free",
        name: "Free pool",
        detail: "every enabled free account",
        kind: "free",
      },
    ];
    const seen = new Set<string>(["free"]);
    for (const item of freeModels) {
      if (!item.enabled) continue;
      const modelOnly = `free/${item.model}`;
      if (!seen.has(modelOnly)) {
        seen.add(modelOnly);
        freeOptions.push({
          ref: modelOnly,
          name: item.model,
          detail: `${item.provider} free pool`,
          kind: "free",
        });
      }
      const pinned = `free:${item.provider}/${item.model}`;
      if (!seen.has(pinned)) {
        seen.add(pinned);
        freeOptions.push({
          ref: pinned,
          name: item.model,
          detail: `free, pinned to ${item.provider}`,
          kind: "free",
        });
      }
    }

    return {
      models: providerModels,
      combos: comboOptions,
      aliases: aliasOptions,
      free: freeOptions,
    };
  }, [models, combos, aliases, freeModels, excludeComboSlug, excludeAliasSlug]);

  const needle = query.trim().toLowerCase();
  const matchesNeedle = (option: PickerOption) =>
    option.name.toLowerCase().includes(needle) ||
    option.detail.toLowerCase().includes(needle) ||
    option.ref.toLowerCase().includes(needle);

  const list = catalogue[category];
  const visible = needle === "" ? list : list.filter(matchesNeedle);
  const elsewhere =
    needle === ""
      ? []
      : CATEGORIES.filter((entry) => entry.id !== category)
          .map((entry) => ({ ...entry, count: catalogue[entry.id].filter(matchesNeedle).length }))
          .filter((entry) => entry.count > 0);

  const addCustom = () => {
    const trimmed = customRef.trim();
    if (trimmed === "" || disabled) return;
    onSelect(trimmed);
    setCustomRef("");
  };

  return (
    <div
      className="flex min-w-0 flex-col gap-2.5"
      onKeyDown={(event) => {
        if (event.key !== "Enter") return;
        if ((event.target as HTMLElement).tagName !== "INPUT") return;
        event.preventDefault();
      }}
    >
      <button
        type="button"
        disabled={disabled}
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
        className={cx(
          "flex min-h-11 w-full items-center justify-between gap-2 rounded-xl px-3.5 text-left text-body font-semibold transition-colors disabled:cursor-not-allowed disabled:opacity-60",
          open ? "bg-surface-3 text-fg" : "bg-surface-2 text-fg hover:bg-surface-3",
        )}
      >
        <span className="flex items-center gap-2">
          <PlusIcon size={15} weight="bold" aria-hidden className="text-accent-text" />
          {triggerLabel}
        </span>
        <span className="text-small font-normal text-muted">
          {open
            ? "Done"
            : list.length > 0
              ? `${list.length} ${CATEGORIES.find((entry) => entry.id === category)?.label.toLowerCase() ?? "targets"}`
              : null}
        </span>
      </button>

      {open ? (
        <div className="flex flex-col gap-2.5 rounded-2xl bg-surface-2 p-2.5">
          <SearchField
            value={query}
            onChange={setQuery}
            label="Search targets"
            placeholder="Search models, combos, aliases…"
            className="bg-surface"
          />
          <Segmented
            options={CATEGORIES}
            value={category}
            onChange={(next) => setCategory(next)}
            ariaLabel="Target kind"
            disabled={disabled}
          />
          {visible.length === 0 ? (
            <div className="flex flex-col gap-1.5 px-1 py-4 text-center">
              <p className="text-small text-muted">
                {needle === "" ? "Nothing to add in this kind yet." : `No match for “${query.trim()}” here.`}
              </p>
              {elsewhere.length > 0 ? (
                <p className="flex flex-wrap justify-center gap-1.5">
                  {elsewhere.map((entry) => (
                    <button
                      key={entry.id}
                      type="button"
                      onClick={() => setCategory(entry.id)}
                      className="rounded-lg bg-surface px-2 py-1 text-small font-medium text-accent-text hover:bg-surface-3"
                    >
                      {entry.count} in {entry.label}
                    </button>
                  ))}
                </p>
              ) : null}
            </div>
          ) : (
            <ul className="flex max-h-72 flex-col gap-0.5 overflow-y-auto">
              {visible.map((option) => {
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
                        "flex min-h-12 w-full items-center gap-2.5 rounded-xl px-2 py-1.5 text-left transition-colors disabled:cursor-not-allowed disabled:opacity-60",
                        picked ? "bg-surface-3" : "hover:bg-row-hover",
                      )}
                    >
                      <TargetMark
                        targetRef={option.ref}
                        classification={{ kind: option.kind, label: "" }}
                        size={30}
                      />
                      <span className="min-w-0 flex-1">
                        <span className="block truncate text-body font-medium text-fg" title={option.ref}>
                          {option.name}
                        </span>
                        <span className="block truncate text-small text-muted">{option.detail}</span>
                      </span>
                      <span
                        className={cx(
                          "inline-flex shrink-0 items-center gap-1 text-small font-medium",
                          picked ? "text-accent-text" : "text-muted",
                        )}
                      >
                        {picked ? <CheckIcon size={14} weight="bold" aria-hidden /> : <PlusIcon size={14} aria-hidden />}
                        {picked ? (mode === "multi" ? `Added ${slot + 1}` : "Selected") : "Add"}
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}

          <div className="flex flex-col gap-2">
            <button
              type="button"
              aria-expanded={customOpen}
              onClick={() => setCustomOpen((prev) => !prev)}
              className="flex items-center self-start rounded-lg px-1 py-1 text-small text-muted underline-offset-4 hover:text-fg hover:underline max-sm:min-h-11 max-sm:px-2"
            >
              Add a reference by hand
            </button>
            {customOpen ? (
              <div className="flex flex-wrap items-center gap-2">
                <div className="min-w-[12rem] flex-1">
                  <Input
                    value={customRef}
                    onChange={setCustomRef}
                    placeholder="provider/model, combo:name, or free/model"
                    ariaLabel="custom target reference"
                    size="lg"
                    mono
                    disabled={disabled}
                    onKeyDown={(event) => {
                      if (event.key !== "Enter") return;
                      event.preventDefault();
                      addCustom();
                    }}
                  />
                </div>
                <Button
                  variant="secondary"
                  onClick={addCustom}
                  disabled={disabled || customRef.trim() === ""}
                  className="max-sm:h-11"
                >
                  <PlusIcon size={13} aria-hidden />
                  Add
                </Button>
              </div>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}
