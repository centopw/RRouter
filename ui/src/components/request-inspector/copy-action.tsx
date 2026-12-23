import type { ReactNode } from "react";
import { Check } from "@phosphor-icons/react";
import { cx } from "../../lib/cx";
import { useCopy } from "../atoms/useCopy";

export function CopyAction({
  value,
  title,
  children,
  className,
  disabled,
  compact = false,
}: {
  value: string;
  title: string;
  children: ReactNode;
  className?: string;
  disabled?: boolean;
  compact?: boolean;
}) {
  const [copied, copy] = useCopy();
  const done = copied === value && value.length > 0;
  return (
    <button
      type="button"
      title={title}
      aria-label={title}
      disabled={disabled}
      onClick={() => copy(value)}
      className={cx(
        "inline-flex items-center gap-1.5 rounded-xl font-semibold text-muted transition-colors hover:bg-surface-3 hover:text-fg disabled:pointer-events-none disabled:opacity-50",
        compact ? "h-7 px-1.5 text-small max-sm:h-8" : "h-10 px-2.5 text-small max-sm:h-11",
        className,
      )}
    >
      {done ? <Check size={14} weight="bold" /> : null}
      {children}
    </button>
  );
}
