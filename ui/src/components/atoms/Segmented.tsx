import * as ToggleGroup from "@radix-ui/react-toggle-group";
import { cx } from "../../lib/cx";

export function Segmented<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  disabled = false,
  className,
  id,
  "aria-describedby": ariaDescribedBy,
  "aria-labelledby": ariaLabelledBy,
  "aria-invalid": ariaInvalid,
}: {
  options: ReadonlyArray<{ id: T; label: string }>;
  value: T;
  onChange: (v: T) => void;
  ariaLabel: string;
  disabled?: boolean;
  className?: string;
  id?: string;
  "aria-describedby"?: string;
  "aria-labelledby"?: string;
  "aria-invalid"?: boolean;
}) {
  return (
    <ToggleGroup.Root
      type="single"
      value={value}
      onValueChange={(next) => {
        if (next) onChange(next as T);
      }}
      disabled={disabled}
      id={id}
      aria-label={ariaLabelledBy ? undefined : ariaLabel}
      aria-labelledby={ariaLabelledBy}
      aria-describedby={ariaDescribedBy}
      aria-invalid={ariaInvalid || undefined}
      className={cx(
        "inline-flex max-w-full items-center gap-0.5 overflow-x-auto rounded-[var(--radius-control)] border border-line bg-surface-2 p-0.5",
        disabled && "cursor-not-allowed",
        className,
      )}
    >
      {options.map((option) => (
        <ToggleGroup.Item
          key={option.id}
          value={option.id}
          onFocus={(event) => {
            if (disabled || option.id === value) return;
            const known = options.some((candidate) => candidate.id === value);
            if (!known) {
              const group = event.currentTarget.closest('[role="radiogroup"]');
              const from = event.relatedTarget;
              const fromGroup =
                from instanceof HTMLElement ? from.closest('[role="radiogroup"]') : null;
              if (group === null || fromGroup !== group) return;
            }
            onChange(option.id);
          }}
          className={cx(
            "h-[26px] shrink-0 whitespace-nowrap rounded-[var(--radius-xs)] px-2.5 text-label-md transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)] max-[820px]:h-9",
            "text-muted data-[state=off]:hover:bg-surface-container data-[state=off]:hover:text-fg",
            "data-[state=on]:bg-surface-lowest data-[state=on]:font-semibold data-[state=on]:text-fg",
            "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
            "disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:bg-transparent disabled:hover:text-muted",
          )}
        >
          {option.label}
        </ToggleGroup.Item>
      ))}
    </ToggleGroup.Root>
  );
}
