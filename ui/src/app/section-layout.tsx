import { NavLink, Outlet, useLocation } from "react-router-dom";
import { useIsAdmin } from "../lib/queries";
import { cx } from "../lib/cx";
import { sectionTabs, type Section } from "./navigation";

export function SectionLayout({ surface }: { surface: Section }) {
  const tabs = sectionTabs(surface, useIsAdmin());
  const { search } = useLocation();
  const preservedSearch = (() => {
    if (surface !== "usage") return "";
    const range = new URLSearchParams(search).get("range");
    return range ? `?range=${encodeURIComponent(range)}` : "";
  })();
  return (
    <>
      {tabs.length > 1 && (
        <nav aria-label={surface + " sections"} className="mb-5 flex flex-wrap gap-1 border-b border-line">
          {tabs.map((tab) => (
            <NavLink
              key={tab.to}
              to={preservedSearch ? `${tab.to}${preservedSearch}` : tab.to}
              className={({ isActive }) => cx(
                "-mb-px inline-flex min-h-11 items-center border-b-2 px-3 text-body min-[1024px]:min-h-9",
                isActive
                  ? "border-[var(--color-nav-accent)] font-semibold text-fg"
                  : "border-transparent text-muted hover:bg-surface-2 hover:text-fg",
              )}
            >
              {tab.label}
            </NavLink>
          ))}
        </nav>
      )}
      <Outlet />
    </>
  );
}
