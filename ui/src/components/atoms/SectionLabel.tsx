import type { ReactNode } from "react";
import { cx } from "../../lib/cx";
import { Text } from "./Text";

export function SectionLabel({
  children,
  className,
  id,
  as = "h3",
}: {
  children: ReactNode;
  className?: string;
  id?: string;
  as?: "h2" | "h3" | "h4" | "div";
}) {
  return (
    <Text
      as={as}
      id={id}
      variant="caption"
      tone="faint"
      className={cx("font-semibold uppercase tracking-[0.08em]", className)}
    >
      {children}
    </Text>
  );
}
