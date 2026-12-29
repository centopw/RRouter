import * as RadixCheckbox from "@radix-ui/react-checkbox";
import { Check, Minus } from "@phosphor-icons/react";
import { useCallback, useEffect, useRef, type Ref } from "react";
import { cx } from "../../lib/cx";

let warnedUnnamed = false;

export function Checkbox({
  checked,
  indeterminate = false,
  onChange,
  label,
  ariaLabel,
  disabled = false,
  className,
  rootRef,
}: {
  checked: boolean;
  indeterminate?: boolean;
  onChange: (next: boolean) => void;
  label?: string;
  ariaLabel?: string;
  disabled?: boolean;
  className?: string;
  rootRef?: Ref<HTMLButtonElement>;
}) {
  const own = useRef<HTMLButtonElement | null>(null);
  const setRef = useCallback(
    (node: HTMLButtonElement | null) => {
      own.current = node;
      if (typeof rootRef === "function") rootRef(node);
      else if (rootRef) rootRef.current = node;
    },
    [rootRef],
  );
  useEffect(() => {
    if (!import.meta.env?.DEV || label || ariaLabel) return;
    if (!own.current || own.current.closest("label")) return;
    if (warnedUnnamed) return;
    warnedUnnamed = true;
    console.warn("Checkbox: no label, ariaLabel or ancestor <label>; the control has no accessible name.");
  }, [label, ariaLabel]);

  const control = (
    <RadixCheckbox.Root
      ref={setRef}
      checked={indeterminate ? "indeterminate" : checked}
      onCheckedChange={(next) => onChange(next === true)}
      disabled={disabled}
      aria-label={ariaLabel ?? label}
      className={cx(
        "relative flex h-4 w-4 shrink-0 items-center justify-center rounded-[4px] border bg-[var(--color-surface)] text-[var(--color-accent-ink)] transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)]",
        "max-sm:before:absolute max-sm:before:-inset-[15px] max-sm:before:content-['']",
        "data-[state=checked]:border-accent data-[state=checked]:bg-accent",
        "data-[state=indeterminate]:border-accent data-[state=indeterminate]:bg-accent",
        "data-[state=unchecked]:border-[var(--color-line-strong)] data-[state=unchecked]:hover:border-fg",
        "focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
        "disabled:cursor-not-allowed disabled:opacity-50",
        className,
      )}
    >
      <RadixCheckbox.Indicator>
        {indeterminate ? (
          <Minus size={11} weight="bold" aria-hidden />
        ) : (
          <Check size={11} weight="bold" aria-hidden />
        )}
      </RadixCheckbox.Indicator>
    </RadixCheckbox.Root>
  );
  if (!label) return control;
  return (
    <label
      className={cx("flex cursor-pointer items-center gap-2 text-small", disabled && "cursor-not-allowed opacity-60")}
      onClick={(event) => {
        if ((event.target as HTMLElement).closest('[role="checkbox"]')) return;
        if (!disabled) onChange(indeterminate ? true : !checked);
      }}
    >
      {control}
      <span>{label}</span>
    </label>
  );
}
