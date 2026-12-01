import { MagnifyingGlass, SidebarSimple } from "@phosphor-icons/react";
import { BrandMark } from "../components/brand-mark";
import { cx } from "../lib/cx";
import { useAppearance } from "../lib/appearance";
import type { Navigation } from "./navigation";
import { NavLinks } from "./nav-links";
import { SessionFooter, SidebarFooter, StarLink, UpdateMarker, type GatewayStatus } from "./sidebar-footer";

export function DesktopSidebar({
  name, logo, note, version, status, groups, collapsed, onCollapse, onSearch,
}: {
  name: string;
  logo?: string;
  note?: string;
  version?: string;
  status: GatewayStatus;
  groups: Navigation;
  collapsed: boolean;
  onCollapse: () => void;
  onSearch: () => void;
}) {
  const { theme } = useAppearance();
  return (
    <aside className={cx(
      "hidden shrink-0 flex-col border-r border-line bg-[var(--color-sidebar)] transition-[width] duration-200 min-[820px]:flex",
      collapsed ? "w-[68px]" : "w-[236px]",
    )}>
        <div className={cx("flex items-center gap-2 pt-3", collapsed ? "justify-center px-2" : "px-3")}>
          {collapsed ? (
            /* One target in the rail: the logo becomes the expand control on hover. */
            <button
              type="button"
              onClick={onCollapse}
              aria-label="expand sidebar"
              aria-expanded={false}
              title="expand sidebar"
              className="group relative flex h-10 w-10 shrink-0 items-center justify-center rounded-lg hover:bg-surface-3 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
            >
              {logo ? (
                <img
                  src={logo}
                  alt=""
                  width={30}
                  height={30}
                  className="h-[30px] w-auto max-w-[36px] select-none object-contain transition-opacity group-hover:opacity-0 group-focus-visible:opacity-0"
                />
              ) : (
                <BrandMark
                  decorative
                  surface={theme}
                  className="h-[30px] w-[49px] select-none transition-opacity group-hover:opacity-0 group-focus-visible:opacity-0"
                />
              )}
              <SidebarSimple
                size={17}
                aria-hidden
                className="absolute text-muted opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100"
              />
            </button>
          ) : (
            <>
              {logo ? (
                <img
                  src={logo}
                  alt=""
                  width={30}
                  height={30}
                  className="h-[30px] w-auto max-w-[52px] shrink-0 select-none object-contain"
                />
              ) : (
                <BrandMark decorative surface={theme} className="h-[30px] w-[49px] shrink-0 select-none" />
              )}
              <span className="min-w-0 flex-1 truncate text-lead font-semibold tracking-[-0.01em] text-fg">
                {name}
              </span>
              <button
                type="button"
                onClick={onCollapse}
                aria-label="collapse sidebar"
                aria-expanded
                title="collapse sidebar"
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-faint hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
              >
                <SidebarSimple size={16} aria-hidden />
              </button>
            </>
          )}
        </div>

        <div className={collapsed ? "px-2 pb-1 pt-3" : "px-3 pb-2 pt-2"}>
          <JumpButton onClick={onSearch} collapsed={collapsed} />
        </div>

      <nav aria-label="Dashboard" className="nav-scroll mt-2 min-h-0 flex-1 overflow-auto px-2 pb-3">
        <NavLinks groups={groups} collapsed={collapsed} />
      </nav>
      <StarLink collapsed={collapsed} />
      <UpdateMarker collapsed={collapsed} />
      <SessionFooter collapsed={collapsed} />
      <SidebarFooter note={note} version={version} status={status} collapsed={collapsed} />
    </aside>
  );
}

/** The sidebar's palette affordance. It is a button, not an input: the real field lives
 *  in the dialog, so ⌘K and the click share one entry point. */
function JumpButton({ onClick, collapsed }: { onClick: () => void; collapsed?: boolean }) {
  if (collapsed) {
    return (
      <button
        type="button"
        onClick={onClick}
        aria-label="Jump to a page or model"
        title="Jump to… (⌘K)"
        className="mx-auto flex h-9 w-9 items-center justify-center rounded-full border border-line-strong bg-surface text-faint hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
      >
        <MagnifyingGlass size={15} aria-hidden />
      </button>
    );
  }
  return (
    <button
      type="button"
      onClick={onClick}
      aria-label="Jump to a page or model"
      className="flex h-9 w-full items-center gap-2 rounded-full border border-line-strong bg-surface px-3 text-left text-body text-muted transition-colors hover:bg-surface-3 hover:text-fg"
    >
      <MagnifyingGlass size={14} aria-hidden />
      <span className="truncate">Jump to…</span>
      <kbd className="ml-auto shrink-0 rounded border border-line px-1 py-0.5 font-sans text-caption text-faint">
        ⌘K
      </kbd>
    </button>
  );
}

