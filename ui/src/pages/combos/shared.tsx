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
  "inline-flex h-10 shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap rounded-xl bg-[var(--comp-button-primary-bg)] px-4 text-body font-semibold text-[var(--comp-button-primary-fg)] transition-[color,background-color,border-color] duration-[var(--duration-state)] ease-[var(--ease-state)] hover:bg-[var(--comp-button-primary-hover)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";

export const QUIET_LINK =
  "inline-flex h-9 max-sm:h-11 shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-xl bg-surface-2 px-3.5 text-small font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text";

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
  if (trimmed === "") return "Give the combo a name.";
  if (models.filter(Boolean).length === 0) return "Add at least one model, combo, alias, or free target.";
  const selfSlug = canonicalSlug(trimmed);
  if (
    selfSlug !== "" &&
    models.some((entry) => canonicalSlug(entry.replace(/^combo:/i, "")) === selfSlug)
  ) {
    return "A combo cannot list itself as a target.";
  }
  if (strategy === "smart" && routerModel === "") return "Choose a router model for smart routing.";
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
