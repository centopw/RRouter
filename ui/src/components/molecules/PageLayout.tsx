import type { ReactNode } from "react";
import { cx } from "../../lib/cx";

export type PageLayoutVariant = "standard" | "focused" | "auth";

const WIDTHS: Record<PageLayoutVariant, string> = {
  standard: "max-w-none",
  focused: "max-w-[880px]",
  auth: "max-w-[440px]",
};

export function PageLayout({
  variant = "standard",
  className,
  children,
}: {
  variant?: PageLayoutVariant;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div
      className={cx(
        "mx-auto flex w-full flex-col gap-2.5",
        WIDTHS[variant],
        className,
      )}
    >
      {children}
    </div>
  );
}
