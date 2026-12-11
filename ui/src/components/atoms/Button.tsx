import { type ComponentPropsWithRef, type ReactNode } from "react";
import { cx } from "../../lib/cx";

type ButtonVariant = "primary" | "secondary" | "ghost" | "danger" | "quiet";
type ButtonSize = "sm" | "md" | "lg";

const SECONDARY_STYLE =
  "border border-[var(--comp-button-secondary-border)] bg-[var(--comp-button-secondary-bg)] text-fg not-aria-disabled:hover:bg-surface-container aria-disabled:border-line aria-disabled:bg-surface-2 aria-disabled:text-faint";

const GHOST_STYLE =
  "border border-transparent bg-transparent text-fg not-aria-disabled:hover:bg-[var(--color-surface-container)] aria-disabled:bg-transparent aria-disabled:text-faint";

const STYLES: Record<ButtonVariant, string> = {
  primary:
    "bg-[var(--comp-button-primary-bg)] text-[var(--comp-button-primary-fg)] border border-transparent not-aria-disabled:hover:bg-[var(--comp-button-primary-hover)] aria-disabled:bg-surface-3 aria-disabled:text-faint",
  secondary: SECONDARY_STYLE,
  ghost: GHOST_STYLE,
  quiet:
    "border border-line bg-surface-lowest text-muted not-aria-disabled:hover:border-[var(--color-outline)] not-aria-disabled:hover:bg-surface-container not-aria-disabled:hover:text-fg aria-disabled:border-line aria-disabled:bg-surface-2 aria-disabled:text-faint",
  danger:
    "border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] text-[var(--color-neg-ink)] not-aria-disabled:hover:border-[var(--color-neg)] aria-disabled:border-line aria-disabled:bg-surface-2 aria-disabled:text-faint",
};

const SIZES: Record<ButtonSize, string> = {
  sm: "h-7 px-2.5 text-label-md",
  md: "h-8 px-3 text-label-lg",
  lg: "h-11 px-5 text-label-lg",
};

export function Button({
  children,
  onClick,
  variant = "ghost",
  disabled = false,
  loading = false,
  pendingLabel = "Working…",
  title,
  type = "button",
  className,
  arrow = false,
  size = "md",
  ariaLabel,
  ref,
  ...props
}: ComponentPropsWithRef<"button"> & {
  children: ReactNode;
  variant?: ButtonVariant;
  loading?: boolean;
  pendingLabel?: string;
  arrow?: boolean;
  size?: ButtonSize;
  ariaLabel?: string;
}) {
  const isDisabled = disabled || loading;
  return (
    <button
      {...props}
      ref={ref}
      type={type}
      title={title}
      aria-label={ariaLabel ?? props["aria-label"]}
      aria-disabled={isDisabled || undefined}
      disabled={disabled && !loading}
      onClick={(event) => {
        if (isDisabled) {
          event.preventDefault();
          return;
        }
        onClick?.(event);
      }}
      className={cx(
        "inline-flex shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap rounded-[var(--comp-button-radius)] font-medium transition-[color,background-color,border-color] duration-[var(--duration-state)] ease-[var(--ease-state)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)] aria-disabled:cursor-not-allowed",
        SIZES[size],
        STYLES[variant],
        className,
      )}
    >
      {loading ? (
        <span
          aria-hidden
          className="h-3.5 w-3.5 shrink-0 animate-spin rounded-full border-2 border-current border-t-transparent motion-reduce:animate-none"
        />
      ) : null}
      {loading ? (
        <>
          <span className="sr-only">{children}</span>
          <span role="status">{pendingLabel}</span>
        </>
      ) : (
        children
      )}
      {arrow ? <span aria-hidden>→</span> : null}
    </button>
  );
}
