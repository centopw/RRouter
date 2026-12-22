import { CaretDown } from "@phosphor-icons/react";
import * as Accordion from "@radix-ui/react-accordion";
import type { ReactNode } from "react";
import { cx } from "../../lib/cx";

export function Disclosure({
  title,
  children,
  className,
  contentClassName,
}: {
  title: string;
  children: ReactNode;
  className?: string;
  contentClassName?: string;
}) {
  return (
    <Accordion.Root type="single" collapsible className={cx("overflow-hidden rounded-2xl bg-surface", className)}>
      <Accordion.Item value="content">
        <Accordion.Header>
          <Accordion.Trigger className="group flex w-full items-center justify-between gap-3 px-[22px] py-4 text-left text-body font-semibold text-fg transition-colors hover:bg-surface-2 focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]">
            {title}
            <CaretDown
              size={13}
              aria-hidden
              className="shrink-0 text-faint transition-transform duration-[var(--duration-micro)] group-data-[state=open]:rotate-180"
            />
          </Accordion.Trigger>
        </Accordion.Header>
        <Accordion.Content className="overflow-hidden data-[state=closed]:hidden">
          <div className={cx("px-[22px] pb-5", contentClassName)}>{children}</div>
        </Accordion.Content>
      </Accordion.Item>
    </Accordion.Root>
  );
}
