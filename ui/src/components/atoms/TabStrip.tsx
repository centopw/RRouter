import type { ReactNode } from "react";
import * as Tabs from "@radix-ui/react-tabs";
import { cx } from "../../lib/cx";

export function TabStrip<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  className,
  children,
}: {
  options: ReadonlyArray<{ id: T; label: string }>;
  value: T;
  onChange: (v: T) => void;
  ariaLabel: string;
  className?: string;
  children: ReactNode;
}) {
  return (
    <Tabs.Root value={value} onValueChange={(next) => onChange(next as T)}>
      <Tabs.List
        aria-label={ariaLabel}
        className={cx(
          "inline-flex items-center gap-0.5 rounded-full border border-line bg-surface-3 p-0.5",
          className,
        )}
      >
        {options.map((option) => (
          <Tabs.Trigger
            key={option.id}
            value={option.id}
            className={cx(
              "h-[26px] rounded-full px-2.5 text-small transition-colors max-[820px]:h-9",
              "text-muted hover:text-fg data-[state=inactive]:hover:bg-surface-2",
              "data-[state=active]:bg-accent data-[state=active]:font-medium data-[state=active]:text-[var(--color-accent-ink)]",
              "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
            )}
          >
            {option.label}
          </Tabs.Trigger>
        ))}
      </Tabs.List>
      {children}
    </Tabs.Root>
  );
}

export const TabPanel = Tabs.Content;
