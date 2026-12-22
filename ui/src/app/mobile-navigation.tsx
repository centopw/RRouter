import * as Dialog from "@radix-ui/react-dialog";
import { DotsThreeIcon, MagnifyingGlassIcon, MoonIcon, SunIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import { Link, useLocation } from "react-router-dom";
import { useAppearance } from "../lib/appearance";
import { cx } from "../lib/cx";
import { AttentionCount, Brand } from "./desktop-sidebar";
import { isActivePath, WORKSPACE_GROUP, type Navigation } from "./navigation";
import { GatewayIndicator, SessionFooter, UpdateMarker, type GatewayStatus } from "./sidebar-footer";

const ICON_BUTTON = "grid size-11 shrink-0 place-items-center rounded-xl text-muted hover:text-fg";

export function MobileHeader({ name, logo, status, onSearch }: {
  name: string; logo?: string; status: GatewayStatus; onSearch: () => void;
}) {
  const { theme, setTheme } = useAppearance();
  const otherTheme = theme === "dark" ? "light" : "dark";
  return (
    <header className="flex h-14 shrink-0 items-center gap-1 pl-4 pr-2.5 min-[1024px]:hidden">
      <Link to="/" aria-label={name} className="mr-auto flex h-11 min-w-0 items-center gap-2.5">
        <Brand name={name} logo={logo} />
        <GatewayIndicator status={status} />
      </Link>
      <button type="button" aria-label="Search" onClick={onSearch} className={ICON_BUTTON}>
        <MagnifyingGlassIcon size={20} aria-hidden />
      </button>
      <button type="button" aria-label={`Switch to ${otherTheme} theme`} onClick={() => setTheme(otherTheme)} className={ICON_BUTTON}>
        {theme === "dark" ? <SunIcon size={20} aria-hidden /> : <MoonIcon size={20} aria-hidden />}
      </button>
    </header>
  );
}

const TAB =
  "relative flex h-[52px] min-w-0 flex-1 flex-col items-center justify-center gap-0.5 rounded-xl text-small";

export function MobileTabs({ groups, attention }: { groups: Navigation; attention: number }) {
  const [open, setOpen] = useState(false);
  const { pathname } = useLocation();
  const primary = groups.find((group) => group.label === WORKSPACE_GROUP)?.leaves ?? [];
  const more = groups.filter((group) => group.label !== WORKSPACE_GROUP);
  const moreActive = !primary.some((leaf) => isActivePath(pathname, leaf.prefix));

  useEffect(() => setOpen(false), [pathname]);

  return (
    <nav
      aria-label="Dashboard"
      className="mobile-tabs mx-2.5 mb-[max(10px,env(safe-area-inset-bottom))] flex shrink-0 gap-0.5 rounded-2xl bg-surface p-1.5 min-[1024px]:hidden"
    >
      {primary.map(({ to, prefix, label, icon: Icon }) => {
        const active = isActivePath(pathname, prefix);
        return (
          <Link
            key={prefix}
            to={to}
            viewTransition
            aria-current={active ? "page" : undefined}
            className={cx(TAB, active ? "nav-active font-semibold text-tile-ink" : "text-muted")}
          >
            <Icon size={20} aria-hidden className="relative" />
            <span className="relative">{label}</span>
            {prefix === "/providers" ? <AttentionCount count={attention} className="absolute right-1.5 top-0.5" /> : null}
          </Link>
        );
      })}
      <Dialog.Root open={open} onOpenChange={setOpen}>
        <Dialog.Trigger className={cx(TAB, moreActive ? "nav-active font-semibold text-tile-ink" : "text-muted")}>
          <DotsThreeIcon size={20} weight="bold" aria-hidden className="relative" />
          <span className="relative">More</span>
        </Dialog.Trigger>
        <Dialog.Portal>
          <Dialog.Overlay className="fixed inset-0 z-[var(--z-modal)] bg-[var(--color-scrim-drawer)] min-[1024px]:hidden" />
          <Dialog.Content
            aria-describedby={undefined}
            className="sheet-panel fixed inset-x-2.5 bottom-2.5 z-[var(--z-modal)] flex max-h-[85dvh] flex-col rounded-2xl bg-surface p-3.5 focus:outline-none min-[1024px]:hidden"
          >
            <div className="flex shrink-0 items-center justify-between pl-3">
              <Dialog.Title className="text-body font-semibold">More</Dialog.Title>
              <Dialog.Close aria-label="Close" className={ICON_BUTTON}>
                <XIcon size={20} aria-hidden />
              </Dialog.Close>
            </div>
            <div className="nav-scroll min-h-0 overflow-y-auto">
              {more.map((group) => (
                <section key={group.label} className="mt-2">
                  <h2 className="px-3 pb-1 text-small text-muted">{group.label}</h2>
                  <ul className="grid grid-cols-2 gap-0.5">
                    {group.leaves.map(({ to, prefix, label, icon: Icon }) => {
                      const active = isActivePath(pathname, prefix);
                      return (
                        <li key={prefix}>
                          <Link
                            to={to}
                            onClick={() => setOpen(false)}
                            aria-current={active ? "page" : undefined}
                            className={cx(
                              "flex h-11 items-center gap-3 rounded-xl px-3 text-body",
                              active ? "bg-tile-cyan font-semibold text-tile-ink" : "text-fg",
                            )}
                          >
                            <Icon size={18} aria-hidden className="shrink-0" />
                            <span className="truncate">{label}</span>
                          </Link>
                        </li>
                      );
                    })}
                  </ul>
                </section>
              ))}
            </div>
            <div className="mt-3 flex shrink-0 flex-col gap-2">
              <UpdateMarker />
              <SessionFooter />
            </div>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </nav>
  );
}
