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
        "group relative shrink-0 cursor-pointer disabled:cursor-not-allowed disabled:opacity-50",
        small ? "h-4 w-7" : "h-6 w-11",
        "max-sm:-my-2.5 max-sm:h-11",
        "before:absolute before:-inset-x-[10px] before:-inset-y-[15px] before:content-[''] max-sm:before:hidden",
        "focus-visible:outline-none",
      )}
    >
      <span
        className={cx(
          "absolute left-0 top-1/2 -translate-y-1/2 rounded-[var(--radius-pill)] border transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)]",
          small ? "h-4 w-7" : "h-6 w-11",
          "group-data-[state=checked]:border-accent group-data-[state=checked]:bg-accent",
          "group-data-[state=unchecked]:border-[var(--color-line-strong)] group-data-[state=unchecked]:bg-surface-3",
          "group-focus-visible:outline group-focus-visible:outline-2 group-focus-visible:outline-offset-2 group-focus-visible:outline-[var(--color-focus-ring)]",
        )}
      >
        <Switch.Thumb
          className={cx(
            "absolute left-0 top-1/2 -translate-y-1/2 rounded-[var(--radius-pill)] bg-[var(--color-surface)] transition-transform duration-[var(--duration-state)] ease-[var(--ease-state)]",
            "data-[state=checked]:bg-[var(--color-accent-ink)]",
            small ? "h-2.5 w-2.5" : "h-4 w-4",
            small
              ? checked ? "translate-x-[13px]" : "translate-x-[3px]"
              : checked ? "translate-x-[22px]" : "translate-x-[3px]",
          )}
        />
      </span>
    </Switch.Root>
  );
}
