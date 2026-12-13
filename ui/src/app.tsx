import { Suspense, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { useQuery } from "@tanstack/react-query";
import { Outlet, useLocation, useNavigate } from "react-router-dom";
import {
  AdminGate,
  AdminRequiredNotice,
  isAdminRequiredState,
} from "./app/admin-gate";
import { DesktopSidebar, type NavCounts } from "./app/desktop-sidebar";
import { MobileNavigation } from "./app/mobile-navigation";
import { isActivePath, navigationFor } from "./app/navigation";
import { RouteLoading } from "./app/route-feedback";
import { TopBar } from "./app/top-bar";
import { CommandPalette } from "./components/command-palette";
import { ADMIN_REQUIRED_EVENT, api } from "./lib/api";
import { useAppearance } from "./lib/appearance";
import { useHealth, useIsAdmin, useModelsCount, useSystem } from "./lib/queries";
import { GATEWAY_SETTINGS_KEY, type Brand } from "./pages/settings/gateway-settings";

const SIDEBAR_COLLAPSED = "rrouter:sidebar-collapsed";
const SETUP_DISMISSED = "rrouter:setup-dismissed";
const BRAND_ACCENT = /^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i;
const DEFAULT_ACCENT = "#c2410c";

function savedFlag(key: string) {
  try {
    return localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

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
  const { palette } = useAppearance();
  const health = useHealth();
  const system = useSystem(isAdmin);
  const modelCount = useModelsCount(true);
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
  const [adminGateError, setAdminGateError] = useState<string | null>(null);
  const [bounced, setBounced] = useState(false);
  const [collapsed, setCollapsed] = useState(() => savedFlag(SIDEBAR_COLLAPSED));
  const groups = useMemo(() => navigationFor(isAdmin), [isAdmin]);
  const current = groups.flatMap((group) => group.leaves).find((leaf) => isActivePath(pathname, leaf.prefix));
  const page = current?.tabs.find((tab) => isActivePath(pathname, tab.to))?.label ?? current?.label;
  const status = health.isError ? "Offline" : health.isSuccess ? "Online" : "Connecting";
  const notice = isAdminRequiredState(location.state) || bounced;
  const counts = useMemo<NavCounts>(() => ({
    models: modelCount.data?.count,
    apiKeys: system.data?.counts.api_keys,
    up: system.data?.counts.active_connections,
    total: system.data?.counts.connections,
  }), [modelCount.data, system.data]);

  useEffect(() => {
    document.title = page ? page + " · " + name : name;
  }, [name, page]);

  useEffect(() => {
    if (palette !== "alabaster") return;
    if (!color || !BRAND_ACCENT.test(color) || color.toLowerCase() === DEFAULT_ACCENT) return;
    const style = document.documentElement.style;
    style.setProperty("--sem-accent", color);
    style.setProperty("--sem-accent-text", color);
    return () => {
      style.removeProperty("--sem-accent");
      style.removeProperty("--sem-accent-text");
    };
  }, [color, palette]);

  useEffect(() => {
    const requireToken = () => {
      setAdminGateError("Your admin token was rejected or has expired. Enter a valid token or sign in.");
      setAdminRequired(true);
    };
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
    if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
    const frame = requestAnimationFrame(() => {
      if (document.querySelector('[role="dialog"], [role="alertdialog"]')) return;
      if (mainRef.current?.querySelector('h1[tabindex="-1"]')) return;
      mainRef.current?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [pathname]);

  useEffect(() => {
    const from = previousPath.current;
    previousPath.current = pathname;
    if (isAdmin || pathname !== "/usage/overview") {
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
        const topbar = document.querySelector<HTMLInputElement>("input[data-topbar-search]");
        if (topbar && topbar.getClientRects().length > 0) {
          topbar.focus();
          topbar.select();
          return;
        }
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
      navigate(`${pathname}${location.search}${location.hash}`, { replace: true, state: null });
    }
  }

  function toggleRail() {
    try {
      localStorage.setItem(SIDEBAR_COLLAPSED, collapsed ? "0" : "1");
    } catch {
    }
    setCollapsed(!collapsed);
  }

  if (adminRequired) {
    return (
      <AdminGate
        initialError={adminGateError}
        onUnlock={() => {
          setAdminRequired(false);
          setAdminGateError(null);
        }}
        onSignIn={() => {
          setAdminRequired(false);
          setAdminGateError(null);
        }}
      />
    );
  }
  return (
    <div className="fixed inset-0 flex flex-col overflow-hidden min-[1024px]:flex-row">
      <a href="#main-content"
        className="sr-only focus:not-sr-only focus:fixed focus:left-3 focus:top-3 focus:z-50 focus:rounded-full focus:bg-bgw-primary focus:px-4 focus:py-2 focus:text-body focus:font-semibold focus:text-bgw-on-primary">
        Skip to content
      </a>
      <DesktopSidebar name={name} logo={logo} note={brand?.footer_text} version={health.data?.version}
        status={status} groups={groups} counts={counts} isAdmin={isAdmin} collapsed={collapsed} onCollapse={toggleRail} />
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        <MobileNavigation name={name} logo={logo} page={page} status={status} groups={groups} onSearch={() => setPaletteOpen(true)} />
        <TopBar isAdmin={isAdmin} groups={groups} />
        <main ref={mainRef} id="main-content" tabIndex={-1}
          style={{ "--app-sidebar-width": collapsed ? "68px" : "256px" } as CSSProperties}
          className="main-scroll min-h-0 min-w-0 flex-1 overflow-y-auto p-6 focus:outline-none lg:p-8">
          <div className="mx-auto flex w-full max-w-[1440px] flex-col gap-6">
            {notice ? <AdminRequiredNotice onDismiss={dismissNotice} /> : null}
            <div key={pathname} className="page-enter">
              <Suspense fallback={<RouteLoading />}><Outlet /></Suspense>
            </div>
          </div>
        </main>
      </div>
      <CommandPalette open={paletteOpen} onClose={() => setPaletteOpen(false)} groups={groups} isAdmin={isAdmin} />
    </div>
  );
}
