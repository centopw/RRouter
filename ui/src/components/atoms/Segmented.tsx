import * as ToggleGroup from "@radix-ui/react-toggle-group";
import { cx } from "../../lib/cx";

/**
 * A small set of mutually exclusive options, backed by Radix ToggleGroup.
 *
 * `type="single"` is a `radiogroup`, where the convention is that arrows select. Radix
 * only moves the roving focus, so the item selects itself on focus.
 */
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
        "inline-flex items-center gap-0.5 rounded-full border border-line bg-surface-3 p-0.5",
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
            // An empty or unknown value means nothing is selected yet. Tabbing into the
            // group must not commit the first option — only a move that started inside the
            // group (the arrow keys) may, so those keep selecting.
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
            "h-[26px] rounded-full px-2.5 text-small transition-colors max-[820px]:h-9",
            "text-muted hover:text-fg data-[state=off]:hover:bg-surface-2",
            "data-[state=on]:bg-accent data-[state=on]:font-medium data-[state=on]:text-[var(--color-accent-ink)]",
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
