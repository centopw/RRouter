import * as Switch from "@radix-ui/react-switch";
import { cx } from "../../lib/cx";

export function Toggle({
  checked,
  onChange,
  label,
  disabled = false,
  size = "md",
  id,
  "aria-describedby": ariaDescribedBy,
  "aria-labelledby": ariaLabelledBy,
  "aria-invalid": ariaInvalid,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
  disabled?: boolean;
  size?: "sm" | "md";
  id?: string;
  "aria-describedby"?: string;
  "aria-labelledby"?: string;
  "aria-invalid"?: boolean;
}) {
  const small = size === "sm";
  return (
    <Switch.Root
      checked={checked}
      onCheckedChange={onChange}
      id={id}
      aria-label={ariaLabelledBy ? undefined : label}
      aria-labelledby={ariaLabelledBy}
      aria-describedby={ariaDescribedBy}
      aria-invalid={ariaInvalid || undefined}
      disabled={disabled}
      className={cx(
        "relative shrink-0 cursor-pointer rounded-[var(--radius-pill)] border transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)] disabled:cursor-not-allowed disabled:opacity-50",
        "before:absolute before:-inset-x-[10px] before:-inset-y-[15px] before:content-['']",
        small ? "h-4 w-7" : "h-6 w-11",
        "data-[state=checked]:border-accent data-[state=checked]:bg-accent",
        "data-[state=unchecked]:border-[var(--color-outline-variant)] data-[state=unchecked]:bg-surface-high",
        "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
      )}
    >
      <Switch.Thumb
        className={cx(
          "absolute left-0 top-1/2 -translate-y-1/2 rounded-[var(--radius-pill)] bg-[var(--color-surface-lowest)] transition-transform duration-[var(--duration-state)] ease-[var(--ease-state)]",
          "data-[state=checked]:bg-[var(--color-accent-ink)]",
          small ? "h-2.5 w-2.5" : "h-4 w-4",
          small
            ? checked ? "translate-x-[13px]" : "translate-x-[3px]"
            : checked ? "translate-x-[22px]" : "translate-x-[3px]",
        )}
      />
    </Switch.Root>
  );
}
