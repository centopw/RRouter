import { CaretDown, CaretUp, DotsSixVertical, X } from "@phosphor-icons/react";
import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import { cx } from "../../components/ui";
import type { Combo, ComboStrategy, ComboTier } from "../../lib/api";
import { canonicalSlug, normalisedPreview } from "../../lib/model-name";
import type { TargetClassification } from "../../components/target-picker";

export const STRATEGIES: Array<{
  id: ComboStrategy;
  label: string;
  badge: string;
  body: string;
  noun: string;
}> = [
  {
    id: "fallback",
    label: "Fallback",
    badge: "fallback",
    body: "Try the models in order; the next one takes over when the previous fails.",
    noun: "fallback chain",
  },
  {
    id: "round_robin",
    label: "Round robin",
    badge: "round robin",
    body: "Rotate which model starts each request; the rest stay the fallback order.",
    noun: "round-robin chain",
  },
  {
    id: "smart",
    label: "Smart routing",
    badge: "smart",
    body: "A router model picks the first candidate; the rest stay the fallback order.",
    noun: "smart chain",
  },
];

export const TIERS: Array<{
  id: ComboTier;
  label: string;
  tone: "neutral" | "accent" | "pos";
  body: string;
}> = [
  {
    id: "subscription",
    label: "subscription",
    tone: "accent",
    body: "Spends an OAuth subscription window before anything metered.",
  },
  { id: "paid", label: "paid", tone: "neutral", body: "Metered API spend." },
  { id: "free", label: "free", tone: "pos", body: "Free-mode accounts; no metered spend." },
];

export const PRIMARY_LINK =
  "inline-flex h-8 shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap rounded-[var(--comp-button-radius)] border border-transparent bg-[var(--comp-button-primary-bg)] px-3 text-label-lg font-medium text-[var(--comp-button-primary-fg)] transition-[color,background-color,border-color] duration-[var(--duration-state)] ease-[var(--ease-state)] hover:bg-[var(--comp-button-primary-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";

export const QUIET_LINK =
  "inline-flex h-7 shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 text-caption font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text";

export function tierOf(combo: Combo): ComboTier | null {
  return combo.tier ?? null;
}

export function strategyOf(combo: Combo): ComboStrategy {
  return combo.strategy ?? "fallback";
}

export function strategyEntry(id: ComboStrategy) {
  return STRATEGIES.find((entry) => entry.id === id) ?? STRATEGIES[0]!;
}

export function tierEntry(id: ComboTier | null | undefined) {
  return TIERS.find((entry) => entry.id === id);
}

export function formProblem(
  name: string,
  models: string[],
  strategy: ComboStrategy,
  routerModel: string,
): string | null {
  const trimmed = name.trim();
  if (trimmed === "") return "Name the combo before saving.";
  if (models.filter(Boolean).length === 0) return "Add at least one target to the chain.";
  const selfSlug = canonicalSlug(trimmed);
  if (
    selfSlug !== "" &&
    models.some((entry) => canonicalSlug(entry.replace(/^combo:/i, "")) === selfSlug)
  ) {
    return "A combo cannot list itself as a candidate.";
  }
  if (strategy === "smart" && routerModel === "") return "Smart routing needs a router model.";
  if (
    strategy === "smart" &&
    selfSlug !== "" &&
    canonicalSlug(routerModel.replace(/^combo:/i, "")) === selfSlug
  ) {
    return "A combo cannot use itself as its router.";
  }
  return null;
}

export function splitColumns<T>(items: T[], columns: number): T[][] {
  return Array.from({ length: columns }, (_, column) =>
    items.filter((_, index) => index % columns === column),
  );
}

export function targetKindLabel(
  candidate: string,
  info: TargetClassification,
): string {
  return info.kind === "provider" ? (candidate.split("/")[0] ?? candidate) : info.label;
}

export function NamePreviewHint({ name }: { name: string }) {
  const preview = normalisedPreview(name);
  if (!preview) return null;
  return (
    <span className="block font-mono text-caption text-faint">
      saved as <span className="text-muted">{preview}</span>
    </span>
  );
}

export function ChainRow({
  modelRef,
  index,
  total,
  classification,
  disabled = false,
  onMove,
  onRemove,
}: {
  modelRef: string;
  index: number;
  total: number;
  classification: TargetClassification;
  disabled?: boolean;
  onMove: (delta: number) => void;
  onRemove: () => void;
}) {
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: modelRef,
    disabled,
  });
  return (
    <li
      ref={setNodeRef}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      className={cx(
        "flex items-center gap-2 rounded-xl border border-bgw-border bg-bgw-surface px-3 py-2",
        isDragging && "opacity-70 shadow-md",
      )}
    >
      <button
        type="button"
        {...attributes}
        {...listeners}
        disabled={disabled}
        aria-label={`Reorder ${modelRef}`}
        className="cursor-grab touch-none rounded p-0.5 text-bgw-muted hover:text-bgw-ink active:cursor-grabbing disabled:cursor-not-allowed disabled:opacity-40"
      >
        <DotsSixVertical size={14} aria-hidden />
      </button>
      <span className="w-4 shrink-0 text-right font-mono text-caption tabular-nums text-bgw-muted">
        {index + 1}
      </span>
      <span className="min-w-0 flex-1 truncate font-mono text-caption text-bgw-ink" title={modelRef}>
        {modelRef}
      </span>
      <span
        className={cx(
          "shrink-0 rounded-md px-2 py-0.5 font-mono text-caption font-medium",
          classification.kind === "free"
            ? "bg-bgw-sage-soft text-bgw-sage"
            : "border border-bgw-border bg-bgw-elevated text-bgw-muted",
        )}
      >
        {classification.label}
      </span>
      <button
        type="button"
        onClick={() => onMove(-1)}
        disabled={disabled || index === 0}
        aria-label={`Move ${modelRef} up`}
        className="rounded p-0.5 text-bgw-muted transition-colors hover:text-bgw-ink disabled:opacity-30"
      >
        <CaretUp size={12} aria-hidden />
      </button>
      <button
        type="button"
        onClick={() => onMove(1)}
        disabled={disabled || index === total - 1}
        aria-label={`Move ${modelRef} down`}
        className="rounded p-0.5 text-bgw-muted transition-colors hover:text-bgw-ink disabled:opacity-30"
      >
        <CaretDown size={12} aria-hidden />
      </button>
      <button
        type="button"
        onClick={onRemove}
        disabled={disabled}
        aria-label={`Remove ${modelRef}`}
        className="rounded p-0.5 text-bgw-muted transition-colors hover:text-[var(--color-neg-ink)] disabled:opacity-30"
      >
        <X size={13} aria-hidden />
      </button>
    </li>
  );
}
