import { createBrowserRouter, Navigate, useLocation } from "react-router-dom";
import { Shell } from "../app";
import { AppearanceProvider } from "../lib/appearance";
import { useIsAdmin } from "../lib/queries";
import { AuthGuard, RequireAdmin } from "../pages/auth/guard";
import { page } from "./build-updates";
import { sectionHome, type Section } from "./navigation";
import { legacyDestination, type LegacyRewrite } from "./redirects";
import { NotFound, RouteError } from "./route-feedback";
import { SectionLayout } from "./section-layout";

const Health = page(() => import("../pages/health"));
const SystemLogs = page(() => import("../pages/system-logs"));
const Webhooks = page(() => import("../pages/webhooks"));
const Keys = page(() => import("../pages/keys"));
const QuickStart = page(() => import("../pages/quickstart"));
const Aliases = page(() => import("../pages/aliases"));
const Combos = page(() => import("../pages/combos"));
const ComboEditor = page(() => import("../pages/combos/editor"));
const Compression = page(() => import("../pages/compression"));
const CapabilitySearch = page(() => import("../pages/capability/search"));
const CapabilityRerank = page(() => import("../pages/capability/rerank"));
const CapabilityEmbeddings = page(() => import("../pages/capability/embeddings"));
const Templates = page(() => import("../pages/templates"));
const Evals = page(() => import("../pages/evals"));
const Models = page(() => import("../pages/models"));
const Presets = page(() => import("../pages/presets"));
const Playground = page(() => import("../pages/playground"));
const Usage = page(() => import("../pages/usage"));
const UsageContext = page(() => import("../pages/usage/context"));
const SettingsGeneral = page(() => import("../pages/settings/general"));
const SettingsAppearance = page(() => import("../pages/settings/appearance"));
const SettingsRuntime = page(() => import("../pages/settings/runtime"));
const SettingsResources = page(() => import("../pages/settings/resources"));
const SettingsProfile = page(() => import("../pages/settings/profile"));
const SettingsSecurity = page(() => import("../pages/settings/security"));
const SettingsSessions = page(() => import("../pages/settings/sessions"));
const Providers = page(() => import("../pages/providers"));
const FreeMode = page(() => import("../pages/free-mode"));
const Setup = page(() => import("../pages/setup"));
const Users = page(() => import("../pages/users"));
const Teams = page(() => import("../pages/teams"));
const Audit = page(() => import("../pages/audit"));
const Topology = page(() =>
  import("../components/live-routing").then((m) => ({ default: m.LiveRoutingCard })),
);
const SignIn = page(() => import("../pages/auth/sign-in"));
const Register = page(() => import("../pages/auth/register"));
const TokenSignIn = page(() => import("../pages/auth/token-signin"));
const SetupAdmin = page(() => import("../pages/auth/setup-admin"));
const Forgot = page(() => import("../pages/auth/forgot"));
const Invite = page(() => import("../pages/auth/invite"));

function TabHome({ surface }: { surface: Section }) {
  return <Legacy to={sectionHome(surface, useIsAdmin())} />;
}

function Legacy({ to, rewrite }: { to: string; rewrite?: LegacyRewrite }) {
  const location = useLocation();
  return <Navigate to={legacyDestination(location, to, rewrite)} replace />;
}

export const router = createBrowserRouter(
  [
    { path: "setup/admin", element: <SetupAdmin />, errorElement: <RouteError /> },
    { path: "sign-in", element: <SignIn />, errorElement: <RouteError /> },
    { path: "sign-in/token", element: <TokenSignIn />, errorElement: <RouteError /> },
    { path: "register", element: <Register />, errorElement: <RouteError /> },
    { path: "forgot", element: <Forgot />, errorElement: <RouteError /> },
    { path: "invite/:token", element: <Invite />, errorElement: <RouteError /> },
    {
      path: "setup",
      element: (
        <AuthGuard>
          <RequireAdmin>
            <Setup />
          </RequireAdmin>
        </AuthGuard>
      ),
      errorElement: <RouteError />,
    },
    {
      path: "/",
      element: (
        <AuthGuard>
          <AppearanceProvider>
            <Shell />
          </AppearanceProvider>
        </AuthGuard>
      ),
      errorElement: <RouteError />,
      children: [
        {
          errorElement: <RouteError />,
          children: [
            { index: true, element: <Legacy to="/usage/overview" /> },
            {
              path: "activity",
              children: [
                { index: true, element: <Legacy to="/usage/requests" /> },
                { path: "logs", element: <Legacy to="/system/logs" /> },
                { path: "audit", element: <Legacy to="/access/audit" /> },
              ],
            },
            {
              path: "usage",
              element: <SectionLayout surface="usage" />,
              children: [
                { index: true, element: <TabHome surface="usage" /> },
                { path: "overview", element: <Usage /> },
                { path: "context", element: <UsageContext /> },
                { path: "requests", element: <Legacy to="/usage/overview" /> },
              ],
            },
            { path: "compression", element: <RequireAdmin><Compression /></RequireAdmin> },
            { path: "capability/search", element: <RequireAdmin><CapabilitySearch /></RequireAdmin> },
            { path: "capability/rerank", element: <RequireAdmin><CapabilityRerank /></RequireAdmin> },
            {
              path: "capability/embeddings",
              element: <RequireAdmin><CapabilityEmbeddings /></RequireAdmin>,
            },
            {
              path: "playground",
              element: <SectionLayout surface="playground" />,
              children: [
                {
                  index: true,
                  element: <TabHome surface="playground" />,
                },
                { path: "chat", element: <RequireAdmin><Playground /></RequireAdmin> },
                { path: "templates", element: <Templates /> },
                { path: "evals", element: <Evals /> },
              ],
            },
            { path: "models", element: <Models /> },
            { path: "providers", element: <Providers /> },
            {
              path: "combos",
              children: [
                { index: true, element: <RequireAdmin><Combos /></RequireAdmin> },
                { path: "new", element: <RequireAdmin><ComboEditor /></RequireAdmin> },
                { path: "edit/:name", element: <RequireAdmin><ComboEditor /></RequireAdmin> },
              ],
            },
            { path: "free-mode", element: <Legacy to="/routing/free-mode" /> },
            { path: "quickstart", element: <QuickStart /> },
            {
              path: "routing",
              element: <SectionLayout surface="routing" />,
              children: [
                {
                  index: true,
                  element: <TabHome surface="routing" />,
                },
                { path: "presets", element: <RequireAdmin><Presets /></RequireAdmin> },
                { path: "aliases", element: <RequireAdmin><Aliases /></RequireAdmin> },
                { path: "combos", element: <Legacy to="/combos" /> },
                { path: "free-mode", element: <RequireAdmin><FreeMode /></RequireAdmin> },
                { path: "topology", element: <Topology /> },
              ],
            },
            {
              path: "access",
              children: [
                { index: true, element: <Legacy to="/access/teams" /> },
                { path: "keys", element: <RequireAdmin><Keys /></RequireAdmin> },
                { path: "quickstart", element: <Legacy to="/quickstart" /> },
                { path: "teams", element: <Teams /> },
                { path: "users", element: <RequireAdmin><Users /></RequireAdmin> },
                { path: "audit", element: <RequireAdmin><Audit /></RequireAdmin> },
              ],
            },
            {
              path: "system",
              children: [
                { index: true, element: <Legacy to="/system/health" /> },
                { path: "health", element: <RequireAdmin><Health /></RequireAdmin> },
                { path: "webhooks", element: <RequireAdmin><Webhooks /></RequireAdmin> },
                { path: "logs", element: <RequireAdmin><SystemLogs /></RequireAdmin> },
                { path: "settings", element: <Legacy to="/settings" /> },
              ],
            },
            {
              path: "settings",
              element: <SectionLayout surface="settings" />,
              children: [
                { index: true, element: <TabHome surface="settings" /> },
                { path: "general", element: <RequireAdmin><SettingsGeneral /></RequireAdmin> },
                { path: "appearance", element: <SettingsAppearance /> },
                { path: "runtime", element: <RequireAdmin><SettingsRuntime /></RequireAdmin> },
                { path: "resources", element: <RequireAdmin><SettingsResources /></RequireAdmin> },
                { path: "profile", element: <SettingsProfile /> },
                { path: "security", element: <SettingsSecurity /> },
                { path: "sessions", element: <SettingsSessions /> },
              ],
            },
            { path: "account", element: <Legacy to="/settings/profile" /> },
            { path: "logs", element: <Legacy to="/system/logs" /> },
            { path: "audit", element: <Legacy to="/access/audit" /> },
            { path: "topology", element: <Legacy to="/routing/topology" /> },
            { path: "templates", element: <Legacy to="/playground/templates" /> },
            { path: "evals", element: <Legacy to="/playground/evals" /> },
            { path: "routing/models", element: <Legacy to="/models" /> },
            {
              path: "routing/providers",
              element: <Legacy to="/providers" rewrite="provider" />,
            },
            { path: "connections", element: <Legacy to="/providers" /> },
            { path: "aliases", element: <Legacy to="/routing/aliases" /> },
            { path: "keys", element: <Legacy to="/access/keys" /> },
            { path: "teams", element: <Legacy to="/access/teams" /> },
            { path: "users", element: <Legacy to="/access/users" /> },
            { path: "diagnostics", element: <Legacy to="/system/health" rewrite="diagnostics" /> },
            { path: "system/diagnostics", element: <Legacy to="/system/health" rewrite="diagnostics" /> },
            { path: "health", element: <Legacy to="/system/health" /> },
            { path: "webhooks", element: <Legacy to="/system/webhooks" /> },
            { path: "system-logs", element: <Legacy to="/system/logs" /> },
            { path: "*", element: <NotFound /> },
          ],
        },
      ],
    },
  ],
  { basename: import.meta.env.BASE_URL.replace(/\/$/, "") || "/" },
);
