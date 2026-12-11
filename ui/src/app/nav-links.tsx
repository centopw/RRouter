import { Link, useLocation } from "react-router-dom";
import { cx } from "../lib/cx";
import { isActivePath, type Navigation } from "./navigation";

export function NavLinks({ groups, collapsed = false, onNavigate }: {
  groups: Navigation;
  collapsed?: boolean;
  onNavigate?: () => void;
}) {
  const { pathname } = useLocation();
  return groups.map(({ label, leaves }, index) => (
    <div key={label} className={index > 0 ? "mt-4 border-t border-line pt-4" : undefined}>
      <div className={collapsed ? "sr-only" : "px-3 pb-1.5 font-mono text-[10px] uppercase tracking-wider text-muted"}>
        {label}
      </div>
      <ul aria-label={label} className="flex flex-col gap-0.5">
        {leaves.map(({ label, to, prefix, icon: Icon }) => {
          const active = isActivePath(pathname, prefix);
          return (
            <li key={prefix}>
              <Link to={to} onClick={onNavigate}
                aria-current={active ? "page" : undefined}
                title={collapsed ? label : undefined}
                aria-label={collapsed ? label : undefined}
                className={cx(
                  "flex min-h-11 items-center rounded-xl text-sm transition-colors min-[1024px]:min-h-9",
                  collapsed ? "justify-center" : "gap-2.5 px-3",
                  active
                    ? "bg-[var(--color-selected)] font-semibold text-[var(--color-accent)]"
                    : "text-muted hover:bg-surface-2 hover:text-fg",
                )}>
                <Icon size={17} weight={active ? "bold" : "regular"} aria-hidden />
                {!collapsed && <span>{label}</span>}
              </Link>
            </li>
          );
        })}
      </ul>
    </div>
  ));
}
