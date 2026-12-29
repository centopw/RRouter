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
        "rounded-[var(--radius-surface)] border border-bgw-border bg-bgw-surface",
        interactive &&
          "transition-colors duration-[var(--duration-state)] ease-[var(--ease-state)] hover:border-bgw-strong hover:bg-bgw-elevated",
        className,
      )}
    >
      {children}
    </As>
  );
}
