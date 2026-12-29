import { MagnifyingGlassIcon } from "@phosphor-icons/react";
import { cx } from "../../lib/cx";

export function SearchField({ value, onChange, label, placeholder, className }: {
  value: string;
  onChange: (value: string) => void;
  label: string;
  placeholder: string;
  className?: string;
}) {
  return (
    <label
      className={cx(
        "flex h-11 min-w-0 items-center gap-2.5 rounded-xl bg-surface-2 px-3.5 text-muted focus-within:outline focus-within:outline-2 focus-within:outline-[var(--color-focus-ring)]",
        className,
      )}
    >
      <MagnifyingGlassIcon size={16} aria-hidden className="shrink-0" />
      <input
        data-search-input
        type="search"
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key !== "Escape" || value === "") return;
          event.preventDefault();
          onChange("");
        }}
        aria-label={label}
        placeholder={placeholder}
        className="w-full min-w-0 bg-transparent text-body text-fg placeholder:text-muted focus:outline-none max-sm:h-11"
      />
    </label>
  );
}
