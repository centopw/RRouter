import * as Toggle from "@radix-ui/react-toggle";
import type { ReactNode } from "react";
import { cx } from "../../lib/cx";

export function FilterChip({
  children,
  on = false,
  bad = false,
  onClick,
  ariaLabel,
}: {
  children: ReactNode;
  on?: boolean;
  bad?: boolean;
  onClick: () => void;
  ariaLabel?: string;
}) {
  return (
    <Toggle.Root
      pressed={on}
      onPressedChange={onClick}
      aria-label={ariaLabel}
      className={cx(
        "inline-flex h-9 items-center gap-1.5 rounded-xl px-3.5 text-small transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)] sm:max-[820px]:h-10 max-sm:h-11 max-sm:min-w-11",
        "data-[state=off]:bg-bgw-elevated data-[state=off]:text-bgw-muted",
        "data-[state=off]:hover:bg-bgw-subtle data-[state=off]:hover:text-bgw-ink",
        bad && "data-[state=off]:bg-[var(--color-neg-tint)] data-[state=off]:text-[var(--color-neg-ink)]",
        "data-[state=on]:bg-bgw-ink data-[state=on]:font-semibold data-[state=on]:text-bgw-on-primary",
        "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
      )}
    >
      {children}
    </Toggle.Root>
  );
}
