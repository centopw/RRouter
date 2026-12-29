import { useContext, useEffect, useRef, type ReactNode } from "react";
import { NavLink } from "react-router-dom";
import { SectionTabsContext } from "../section-tabs";
import { cx } from "../../lib/cx";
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
  const section = useContext(SectionTabsContext);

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
    <header ref={header} className="mb-2.5 px-2">
      <div className="flex min-h-[52px] flex-wrap items-center justify-between gap-x-6 gap-y-2">
        <div className="flex min-w-0 flex-wrap items-center gap-x-5 gap-y-1">
          <Heading level={1} variant="title" tabIndex={-1}>{title}</Heading>
          {section && section.tabs.length > 1 ? (
            <nav aria-label={section.label} className="tab-strip -mx-1 flex max-w-full gap-0.5 overflow-x-auto px-1 py-1">
              {section.tabs.map((tab) => (
                <NavLink
                  key={tab.to}
                  to={tab.to}
                  viewTransition
                  className={({ isActive }) =>
                    cx(
                      "flex h-11 shrink-0 items-center rounded-xl px-3.5 text-body transition-colors",
                      isActive ? "bg-surface-3 text-fg dark:bg-surface-2" : "text-muted hover:text-fg",
                    )
                  }
                >
                  {tab.label}
                </NavLink>
              ))}
            </nav>
          ) : null}
        </div>
        {actions ? <Inline gap="sm" wrap>{actions}</Inline> : null}
      </div>
      {subtitle ? (
        <Text
          as="p"
          variant="caption"
          tone="muted"
          className={cx("mb-2 max-w-[72ch] text-pretty", actions ? "max-sm:mt-2" : null)}
        >
          {subtitle}
        </Text>
      ) : null}
      {tabs ? <div className="mt-2">{tabs}</div> : null}
    </header>
  );
}
