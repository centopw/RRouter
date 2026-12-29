import { Check, Copy } from "@phosphor-icons/react";
import { cx } from "../../lib/cx";
import { useCopy } from "./useCopy";

export function CopyIconButton({
  value,
  label = "Copy",
  className,
}: {
  value: string;
  label?: string;
  className?: string;
}) {
  const [copied, copy] = useCopy();
  const done = copied === value;
  return (
    <>
      <button
        type="button"
        onClick={() => copy(value)}
        aria-label={done ? "Copied" : label}
        title={done ? "Copied" : label}
        className={cx(
          "inline-flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-[var(--radius-xs)] text-faint transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)] enabled:hover:bg-surface-2 enabled:hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)] disabled:cursor-not-allowed disabled:opacity-50 max-sm:-m-2.5 max-sm:h-11 max-sm:w-11",
          className,
        )}
      >
        {done ? (
          <Check size={13} weight="bold" aria-hidden />
        ) : (
          <Copy size={13} aria-hidden />
        )}
      </button>
      <span role="status" aria-live="polite" className="sr-only">
        {done ? "Copied to clipboard" : ""}
      </span>
    </>
  );
}
