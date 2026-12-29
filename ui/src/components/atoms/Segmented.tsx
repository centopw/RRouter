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
        "inline-flex max-w-full items-center gap-0.5 overflow-x-auto rounded-[var(--radius-control)]",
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
            "h-10 max-sm:h-11 max-sm:min-w-11 shrink-0 whitespace-nowrap rounded-xl px-3.5 text-body transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)]",
            "text-muted data-[state=off]:hover:text-fg",
            "data-[state=on]:bg-surface-3 data-[state=on]:text-fg",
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
