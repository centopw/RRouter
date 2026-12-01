import type { ReactNode } from "react";
import { cx } from "../../lib/cx";
import { Text } from "./Text";

/**
 * Small all-caps label used above groups of controls. It is a heading so screen-reader
 * heading navigation finds the form sections, and `id` lets a caller point a
 * `role="group" aria-labelledby` at it.
 */
export function SectionLabel({
  children,
  className,
  id,
  as = "h3",
}: {
  children: ReactNode;
  className?: string;
  id?: string;
  /** `h2` inside a modal body that sits under an `h1`; `div` opts out of heading navigation. */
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
