import { type ReactNode } from "react";
import { cx } from "../../lib/cx";

export type BadgeTone = "neutral" | "pos" | "neg" | "warn" | "info" | "accent";
export type BadgeSize = "sm" | "md";
export type BadgeShape = "chip" | "pill";

const TONES: Record<BadgeTone, string> = {
  neutral: "border-[var(--color-outline-variant)] bg-surface-2 text-muted",
  pos: "border-[var(--color-pos-line)] bg-[var(--color-pos-tint)] text-[var(--color-pos-ink)]",
  neg: "border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] text-[var(--color-neg-ink)]",
  warn: "border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] text-[var(--color-warn-ink)]",
  info: "border-[var(--color-info-line)] bg-[var(--color-info-tint)] text-[var(--color-info)]",
  accent: "border-[var(--color-info-line)] bg-[var(--color-info-tint)] text-[var(--color-accent-text)]",
};

const SIZES: Record<BadgeSize, string> = {
  sm: "px-2 py-0.5 text-label-sm",
  md: "px-2.5 py-0.5 text-label-md",
};

const SHAPES: Record<BadgeShape, string> = {
  chip: "rounded-[var(--radius-xs)]",
  pill: "rounded-[var(--radius-pill)]",
};

export function Badge({
  children,
  tone = "neutral",
  size = "sm",
  shape = "chip",
  title,
  className,
}: {
  children: ReactNode;
  tone?: BadgeTone;
  size?: BadgeSize;
  shape?: BadgeShape;
  title?: string;
  className?: string;
}) {
  return (
    <span
      title={title}
      className={cx(
        "inline-flex max-w-full min-w-0 items-center gap-1 border font-medium",
        SHAPES[shape],
        SIZES[size],
        TONES[tone],
        className,
      )}
    >
      <span className="min-w-0 truncate">{children}</span>
    </span>
  );
}
