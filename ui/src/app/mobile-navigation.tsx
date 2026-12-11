import * as Dialog from "@radix-ui/react-dialog";
import { ListIcon, MagnifyingGlassIcon, XIcon } from "@phosphor-icons/react";
import { useEffect, useState } from "react";
import { useLocation } from "react-router-dom";
import { BrandLogo, BrandMark } from "../components/brand-mark";
import { useAppearance } from "../lib/appearance";
import { NavLinks } from "./nav-links";
import type { Navigation } from "./navigation";
import { GatewayIndicator, SessionFooter, UpdateMarker, type GatewayStatus } from "./sidebar-footer";

export function MobileNavigation({ groups, name, logo, page, status, onSearch }: {
  groups: Navigation; name: string; logo?: string; page?: string; status: GatewayStatus; onSearch: () => void;
}) {
  const [open, setOpen] = useState(false);
  const { pathname } = useLocation();
  const { theme } = useAppearance();
  const defaultBrand = !logo && name === "RRouter";
  useEffect(() => setOpen(false), [pathname]);
  useEffect(() => {
    if (!open) return;
    const desktop = window.matchMedia("(min-width: 1024px)");
    const closeOnDesktop = () => { if (desktop.matches) setOpen(false); };
    desktop.addEventListener("change", closeOnDesktop);
    return () => desktop.removeEventListener("change", closeOnDesktop);
  }, [open]);

  return (
    <header className="flex h-14 shrink-0 items-center gap-2 border-b border-line bg-surface px-3 min-[1024px]:hidden">
      {logo ? <img src={logo} alt="" className="h-6 w-auto max-w-10 object-contain" />
        : defaultBrand ? <BrandLogo decorative className="h-6 w-auto shrink-0 text-bgw-ink" />
          : <BrandMark decorative surface={theme} className="h-6 w-9 shrink-0" />}
      <span className="min-w-0 flex-1 truncate text-sm" title={name}>
        {defaultBrand ? (
          page ? <strong>{page}</strong> : null
        ) : (
          <>
            <span className={page ? "text-muted" : "font-semibold"}>{name}</span>
            {page && <><span aria-hidden className="px-2 text-faint">/</span><strong>{page}</strong></>}
          </>
        )}
      </span>
      <GatewayIndicator status={status} />
      <button aria-label="Jump to a page or model" type="button" onClick={onSearch}
        className="grid size-11 shrink-0 place-items-center rounded-lg text-muted hover:bg-surface-2">
        <MagnifyingGlassIcon size={19} aria-hidden />
      </button>
      <Dialog.Root open={open} onOpenChange={setOpen}>
        <Dialog.Trigger asChild>
          <button aria-label="Open navigation" type="button"
            className="grid size-11 shrink-0 place-items-center rounded-lg border border-line text-fg hover:bg-surface-2">
            <ListIcon size={20} aria-hidden />
          </button>
        </Dialog.Trigger>
        <Dialog.Portal>
          <Dialog.Overlay className="fixed inset-0 z-[var(--z-modal)] bg-[var(--color-scrim-drawer)]" />
          <Dialog.Content aria-describedby={undefined}
            className="drawer-panel fixed inset-y-0 right-0 z-[var(--z-modal)] flex w-[min(90vw,360px)] flex-col border-l border-line bg-surface shadow-[var(--shadow-modal)]">
            <div className="flex h-14 shrink-0 items-center justify-between border-b border-line px-4">
              <Dialog.Title className="text-sm font-semibold">Navigation</Dialog.Title>
              <Dialog.Close aria-label="Close navigation" className="grid size-11 place-items-center rounded-lg hover:bg-surface-2">
                <XIcon size={19} aria-hidden />
              </Dialog.Close>
            </div>
            <nav aria-label="Dashboard" className="nav-scroll min-h-0 flex-1 overflow-y-auto p-3">
              <NavLinks groups={groups} onNavigate={() => setOpen(false)} />
            </nav>
            <UpdateMarker />
            <SessionFooter />
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </header>
  );
}
