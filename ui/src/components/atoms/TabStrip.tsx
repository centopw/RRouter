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
          "inline-flex max-w-full items-center gap-0.5 overflow-x-auto rounded-[var(--radius-md)] border border-bgw-border bg-bgw-elevated p-1",
          className,
        )}
      >
        {options.map((option) => (
          <Tabs.Trigger
            key={option.id}
            value={option.id}
            className={cx(
              "h-[26px] shrink-0 whitespace-nowrap rounded-[var(--radius-control)] px-2.5 text-label-md transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)] max-[820px]:h-9",
              "text-bgw-muted data-[state=inactive]:hover:bg-bgw-subtle data-[state=inactive]:hover:text-bgw-ink",
              "data-[state=active]:bg-bgw-surface data-[state=active]:font-semibold data-[state=active]:text-bgw-ink",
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
