import { type ReactNode } from "react";
import { cx } from "../../lib/cx";

export type BadgeTone = "neutral" | "pos" | "neg" | "warn" | "info" | "accent";
export type BadgeSize = "sm" | "md";
export type BadgeShape = "chip" | "pill";

const TONES: Record<BadgeTone, string> = {
  neutral: "border-transparent bg-bgw-subtle text-bgw-muted",
  pos: "border-transparent bg-bgw-sage-soft text-bgw-sage",
  neg: "border-transparent bg-[var(--color-neg-tint)] text-[var(--color-neg-ink)]",
  warn: "border-transparent bg-bgw-amber-soft text-bgw-amber",
  info: "border-transparent bg-bgw-primary-soft text-bgw-primary",
  accent: "border-transparent bg-bgw-primary-soft text-bgw-primary",
};

const SIZES: Record<BadgeSize, string> = {
  sm: "px-1.5 py-0.5 font-mono text-[10px] font-semibold leading-4",
  md: "px-2 py-0.5 text-label-md",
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
