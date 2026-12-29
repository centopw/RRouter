import { WarningCircle } from "@phosphor-icons/react";
import { cx } from "../../lib/cx";

export function ErrorNote({
  error,
  onRetry,
  title = "Request failed",
  className,
}: {
  error: unknown;
  onRetry?: () => void;
  title?: string;
  className?: string;
}) {
  const message = error instanceof Error ? error.message : String(error);
  return (
    <div
      role="alert"
      className={cx(
        "grid grid-cols-[auto_minmax(0,1fr)_auto] items-start gap-x-2.5 gap-y-1 rounded-[var(--radius-surface)] border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-3 py-2 text-body text-[var(--color-neg-ink)]",
        className,
      )}
    >
      <span className="flex h-[22px] shrink-0 items-center">
        <WarningCircle size={16} aria-hidden className="text-[var(--color-neg)]" />
      </span>
      <div className="min-w-0">
        <p className="font-semibold">{title}</p>
        <p className="mt-0.5 text-small [overflow-wrap:anywhere]">{message}</p>
      </div>
      {onRetry ? (
        <button
          type="button"
          onClick={onRetry}
          className="cursor-pointer rounded-sm px-1 py-0.5 text-small font-medium underline underline-offset-2 hover:opacity-80 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
        >
          Retry
        </button>
      ) : null}
    </div>
  );
}
