import { type ReactNode } from "react";
import { cx } from "../../lib/cx";

const PADDING = {
  default: "px-5 py-3.5",
  compact: "px-4 py-2.5",
  none: "",
} as const;

export type CardHeaderPadding = keyof typeof PADDING;

export function CardHeader({
  title,
  icon,
  meta,
  action,
  padding = "default",
  className,
}: {
  title: string;
  icon?: ReactNode;
  meta?: ReactNode;
  action?: ReactNode;
  padding?: CardHeaderPadding;
  className?: string;
}) {
  return (
    <div className={cx("flex flex-wrap items-center justify-between gap-2", PADDING[padding], className)}>
      <div className="flex min-w-0 items-center gap-2">
        {icon ? (
          <span aria-hidden="true" className="inline-flex shrink-0 items-center text-accent-text">
            {icon}
          </span>
        ) : null}
        <h2 className="truncate text-body font-bold tracking-tight text-bgw-ink">{title}</h2>
        {meta ? <span className="shrink-0 text-caption text-faint tnum">{meta}</span> : null}
      </div>
      {action}
    </div>
  );
}
