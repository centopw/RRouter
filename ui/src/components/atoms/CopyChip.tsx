import { type FocusEvent } from "react";
import { cx } from "../../lib/cx";
import { CopyIconButton } from "./CopyIconButton";

export function CopyChip({
  value,
  label,
  className,
}: {
  value: string;
  label?: string;
  className?: string;
}) {
  const select = (event: FocusEvent<HTMLInputElement>) => {
    event.currentTarget.select();
  };
  return (
    <div
      className={cx(
        "inline-flex min-w-0 max-w-full items-center gap-1 rounded-[var(--radius-xs)] border border-line bg-surface-2 py-0.5 pl-2.5 pr-1",
        "has-[input:focus-visible]:outline has-[input:focus-visible]:outline-2 has-[input:focus-visible]:outline-offset-2 has-[input:focus-visible]:outline-[var(--color-focus-ring)]",
        className,
      )}
    >
      <input
        readOnly
        value={value}
        aria-label={label ?? value}
        title={value}
        spellCheck={false}
        onFocus={select}
        className="w-[11rem] min-w-0 flex-1 bg-transparent font-mono text-mono-sm num text-muted focus:outline-none max-sm:h-11"
      />
      <CopyIconButton value={value} label={label ? `Copy ${label}` : `Copy ${value}`} />
    </div>
  );
}
