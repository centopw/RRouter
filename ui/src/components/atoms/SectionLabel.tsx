import type { ReactNode } from "react";
import { cx } from "../../lib/cx";

export function SectionLabel({
  children,
  className,
  id,
  as: Tag = "h3",
}: {
  children: ReactNode;
  className?: string;
  id?: string;
  as?: "h2" | "h3" | "h4" | "div";
}) {
  return (
    <Tag
      id={id}
      className={cx(
        "font-mono text-[10px] font-semibold uppercase tracking-[0.12em] text-bgw-muted",
        className,
      )}
    >
      {children}
    </Tag>
  );
}
