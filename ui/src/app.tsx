import { Suspense, useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Outlet, useLocation, useNavigate } from "react-router-dom";
import {
  AdminGate,
  AdminRequiredNotice,
  isAdminRequiredState,
} from "./app/admin-gate";
import { DesktopSidebar } from "./app/desktop-sidebar";
import { MobileNavigation } from "./app/mobile-navigation";
import { isActivePath, navigationFor } from "./app/navigation";
import { RouteLoading } from "./app/route-feedback";
import { CommandPalette } from "./components/command-palette";
import { ADMIN_REQUIRED_EVENT, api } from "./lib/api";
import { useHealth, useIsAdmin, useSystem } from "./lib/queries";
import { GATEWAY_SETTINGS_KEY, type Brand } from "./pages/settings/gateway-settings";

const SIDEBAR_COLLAPSED = "rrouter:sidebar-collapsed";
const SETUP_DISMISSED = "rrouter:setup-dismissed";

function savedFlag(key: string) {
  try {
    return localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

/**
 * Every path the navigation can reach, and whether a member's navigation reaches it too.
 * Built from both nav variants so an admin-only page can be recognised without a second
 * source of truth; the unknown-path default is "not admin-only".
 */
const ROUTE_ACCESS = (() => {
  const paths = (isAdmin: boolean) => {
    const found = new Set<string>();
    for (const group of navigationFor(isAdmin)) {
      for (const leaf of group.leaves) {
        found.add(leaf.prefix);
        found.add(leaf.to);
        for (const tab of leaf.tabs) found.add(tab.to);
      }
    }
    return found;
  };
  const member = paths(false);
  const access = new Map<string, boolean>();
  for (const path of member) access.set(path, false);
  for (const path of paths(true)) access.set(path, !member.has(path));
  return access;
})();

/** True when only the administrator's navigation reaches this path. */
function needsAdministrator(pathname: string): boolean {
  let match: string | null = null;
  for (const path of ROUTE_ACCESS.keys()) {
    if (pathname !== path && !pathname.startsWith(path + "/")) continue;
    if (match === null || path.length > match.length) match = path;
  }
  return match !== null && ROUTE_ACCESS.get(match) === true;
}

function findActiveSearchInput(root: HTMLElement | null): HTMLInputElement | null {
  if (!root) return null;
  const selector = [
    'input[data-search-input]:not(:disabled)',
    'input[type="search"]:not(:disabled)',
    'input[placeholder*="search" i]:not(:disabled)',
    'input[placeholder*="filter" i]:not(:disabled)',
    'input[aria-label*="search" i]:not(:disabled)',
    'input[aria-label*="filter" i]:not(:disabled)',
  ].join(", ");
  const candidates = root.querySelectorAll<HTMLInputElement>(selector);
  for (const input of candidates) {
    if (input.getClientRects().length > 0) return input;
  }
  return null;
}

export function Shell() {
  const isAdmin = useIsAdmin();
  const health = useHealth();
  const system = useSystem(isAdmin);
  const settings = useQuery({
    queryKey: GATEWAY_SETTINGS_KEY,
    queryFn: () => api.get<Brand>("/api/settings"),
    staleTime: 60_000,
    enabled: isAdmin,
  });
  const brand = isAdmin ? settings.data : undefined;
  const name = brand?.brand_name?.trim() || "RRouter";
  const color = brand?.brand_color?.trim();
  const logoUrl = brand?.logo_url?.trim();
  const logo = logoUrl && /^(https?:\/\/|data:image\/)/.test(logoUrl) ? logoUrl : undefined;
  const location = useLocation();
  const { pathname } = location;
  const navigate = useNavigate();
  const mainRef = useRef<HTMLElement>(null);
  const previousPath = useRef(pathname);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [adminRequired, setAdminRequired] = useState(false);
  const [bounced, setBounced] = useState(false);
  const [collapsed, setCollapsed] = useState(() => savedFlag(SIDEBAR_COLLAPSED));
  const groups = useMemo(() => navigationFor(isAdmin), [isAdmin]);
  const current = groups.flatMap((group) => group.leaves).find((leaf) => isActivePath(pathname, leaf.prefix));
  const page = current?.tabs.find((tab) => isActivePath(pathname, tab.to))?.label ?? current?.label;
  const status = health.isError ? "Offline" : health.isSuccess ? "Online" : "Connecting";
  const notice = isAdminRequiredState(location.state) || bounced;

  useEffect(() => {
    document.title = page ? page + " · " + name : name;
  }, [name, page]);

  useEffect(() => {
    if (!color || !/^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(color)) return;
    const style = document.documentElement.style;
    style.setProperty("--color-accent", color);
    return () => { style.removeProperty("--color-accent"); };
  }, [color]);

  useEffect(() => {
    const requireToken = () => setAdminRequired(true);
    window.addEventListener(ADMIN_REQUIRED_EVENT, requireToken);
    return () => window.removeEventListener(ADMIN_REQUIRED_EVENT, requireToken);
  }, []);

  useEffect(() => {
    const counts = system.data?.counts;
    if (isAdmin && counts?.connections === 0 && counts.api_keys === 0 && !savedFlag(SETUP_DISMISSED)) {
      navigate("/setup", { replace: true });
    }
  }, [isAdmin, system.data, navigate]);

  useEffect(() => {
    mainRef.current?.scrollTo(0, 0);
    // A dialog that survived the navigation keeps focus; do not pull it out.
    if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
    // The routed subtree is re-keyed by pathname, so PageHeader focuses the new h1
    // itself. Pages without one (404, redirect landing) get the main region instead.
    const frame = requestAnimationFrame(() => {
      if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
      if (mainRef.current?.querySelector('h1[tabindex="-1"]')) return;
      mainRef.current?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [pathname]);

  // `RequireAdmin` sends a member from an admin-only page to /activity. Notice that
  // bounce so the replacement page can say why; a guard that passes router state (see
  // `adminRequiredState`) is preferred and short-circuits this.
  useEffect(() => {
    const from = previousPath.current;
    previousPath.current = pathname;
    if (isAdmin || pathname !== "/activity") {
      setBounced(false);
      return;
    }
    if (from !== pathname && needsAdministrator(from)) setBounced(true);
  }, [isAdmin, pathname]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        if (!paletteOpen && document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
        e.preventDefault();
        setPaletteOpen((v) => !v);
        return;
      }
      if (e.key === "/" && !e.metaKey && !e.ctrlKey && !e.altKey && !paletteOpen) {
        const target = e.target as HTMLElement | null;
        if (
          target &&
          (target.tagName === "INPUT" ||
            target.tagName === "TEXTAREA" ||
            target.tagName === "SELECT" ||
            target.isContentEditable)
        ) {
          return;
        }
        if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
        const searchInput = findActiveSearchInput(mainRef.current);
        if (searchInput) {
          e.preventDefault();
          searchInput.focus();
          searchInput.select?.();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [paletteOpen]);

  function dismissNotice() {
    setBounced(false);
    if (isAdminRequiredState(location.state)) {
      // Drop the reason from this history entry so a dismiss sticks across a reload.
      navigate(`${pathname}${location.search}${location.hash}`, { replace: true, state: null });
    }
  }

  function toggleRail() {
    try {
      localStorage.setItem(SIDEBAR_COLLAPSED, collapsed ? "0" : "1");
    } catch {
      // Keep the user's choice for this visit when storage is unavailable.
    }
    setCollapsed(!collapsed);
  }

  if (adminRequired) return <AdminGate onUnlock={() => setAdminRequired(false)} />;
  return (
    <div className="fixed inset-0 flex flex-col overflow-hidden min-[820px]:flex-row">
      <a href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:left-3 focus:top-3 focus:z-50 focus:rounded-full focus:bg-accent focus:px-4 focus:py-2 focus:text-body focus:font-semibold focus:text-[var(--color-accent-ink)]">
        Skip to content
      </a>
      <DesktopSidebar name={name} logo={logo} note={brand?.footer_text} version={health.data?.version}
        status={status} groups={groups} collapsed={collapsed} onCollapse={toggleRail} onSearch={() => setPaletteOpen(true)} />
      <MobileNavigation name={name} logo={logo} page={page} status={status} groups={groups} onSearch={() => setPaletteOpen(true)} />
      <main ref={mainRef} id="main-content" tabIndex={-1}
        className="main-scroll min-h-0 min-w-0 flex-1 overflow-y-auto px-4 py-4 focus:outline-none min-[820px]:px-10 min-[820px]:pb-14 min-[820px]:pt-8">
        <div className="mx-auto w-full max-w-[1160px]">
          {notice ? <AdminRequiredNotice onDismiss={dismissNotice} /> : null}
          <div key={pathname} className="page-enter">
            <Suspense fallback={<RouteLoading />}><Outlet /></Suspense>
          </div>
        </div>
      </main>
      <CommandPalette open={paletteOpen} onClose={() => setPaletteOpen(false)} groups={groups} isAdmin={isAdmin} />
    </div>
  );
}
