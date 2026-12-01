import { useEffect, useRef, type ReactNode } from "react";
import { Heading } from "../atoms/Heading";
import { Inline } from "../atoms/Inline";
import { Text } from "../atoms/Text";

/**
 * The one h1 of a page, and the focus stop that tells a screen reader the page changed.
 * The routed subtree is re-keyed by pathname in `Shell`, so this remounts on navigation;
 * focusing the heading announces "Audit, heading level 1" and leaves the reader at the
 * top of the new content instead of on the sidebar link they just pressed.
 */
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
    // One frame after mount, so a dialog belonging to the page we just left has finished
    // unmounting and cannot veto the focus stop; a dialog that is still open keeps it.
    const frame = requestAnimationFrame(() => {
      const heading = header.current?.querySelector<HTMLElement>('h1[tabindex="-1"]');
      if (!heading) return;
      if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
      // A control that autofocused itself while mounting wins over the heading.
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
    <header ref={header} className="mb-5 sm:mb-6">
      <div className="flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
        <div className="min-w-0 flex-[1_1_18rem]">
          <Heading level={1} tabIndex={-1} className="text-balance">{title}</Heading>
          {subtitle ? <Text as="p" tone="muted" className="mt-1 max-w-[72ch] text-pretty">{subtitle}</Text> : null}
        </div>
        {actions ? <Inline gap="sm" wrap>{actions}</Inline> : null}
      </div>
      {tabs ? <div className="mt-5 border-b border-line">{tabs}</div> : null}
    </header>
  );
}
