import { useEffect, useRef, type ReactNode } from "react";
import { Heading } from "../atoms/Heading";
import { Inline } from "../atoms/Inline";
import { Text } from "../atoms/Text";

export function PageHeader({
  title,
  subtitle,
  actions,
  tabs,
}: {
  title: string;
  subtitle?: string;
  actions?: ReactNode;
  tabs?: ReactNode;
}) {
  const header = useRef<HTMLElement>(null);

  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      const heading = header.current?.querySelector<HTMLElement>('h1[tabindex="-1"]');
      if (!heading) return;
      if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
      const active = document.activeElement;
      if (
        active instanceof HTMLElement &&
        active !== heading &&
        active.matches("input, textarea, select, [contenteditable]")
      ) {
        return;
      }
      heading.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [title]);

  return (
    <header ref={header} className="mb-6">
      <div className="flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
        <div className="min-w-0 flex-[1_1_18rem]">
          <Heading level={1} tabIndex={-1} className="text-balance font-display min-[1024px]:text-[34px] min-[1024px]:leading-[40px] min-[1024px]:tracking-[-0.5px]">{title}</Heading>
          {subtitle ? <Text as="p" tone="muted" className="mt-1.5 max-w-[72ch] text-pretty text-body">{subtitle}</Text> : null}
        </div>
        {actions ? <Inline gap="sm" wrap>{actions}</Inline> : null}
      </div>
      {tabs ? <div className="mt-5 border-b border-line">{tabs}</div> : null}
    </header>
  );
}
