import { type ReactNode } from "react";
import { cx } from "../../lib/cx";

export function Card({
  children,
  className,
  interactive = false,
  as: As = "section",
}: {
  children: ReactNode;
  className?: string;
  interactive?: boolean;
  as?: "section" | "div" | "article";
}) {
  return (
    <As
      className={cx(
        "rounded-[var(--radius-surface)] border border-line bg-surface",
        interactive &&
          "transition-colors duration-100 ease-out hover:border-line-strong hover:bg-[var(--color-row-hover)]",
        className,
      )}
    >
      {children}
    </As>
  );
}
