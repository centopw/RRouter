import { Button } from "../../components/ui";
import { useEffect, type ReactNode } from "react";
import { Navigate, useLocation, useNavigate } from "react-router-dom";
import { adminToken, SIGN_IN_REQUIRED_EVENT } from "../../lib/api";
import { useAuthState, useIsAdmin } from "../../lib/queries";
import { adminRequiredState } from "../../app/admin-gate";
import { AuthCard, AuthNotice, AuthShell } from "../../components/auth-form";

function signInPath(location: { pathname: string; search: string }): string {
  const next = `${location.pathname}${location.search}`;
  return `/sign-in?next=${encodeURIComponent(next)}`;
}

export function AuthGuard({ children }: { children: ReactNode }) {
  const state = useAuthState();
  const location = useLocation();
  const navigate = useNavigate();

  useEffect(() => {
    const toSignIn = () => navigate(signInPath(location), { replace: true });
    window.addEventListener(SIGN_IN_REQUIRED_EVENT, toSignIn);
    return () => window.removeEventListener(SIGN_IN_REQUIRED_EVENT, toSignIn);
  }, [navigate, location]);

  if (state.isLoading) {
    return (
      <AuthShell>
        <p className="text-center text-body text-muted">Loading…</p>
      </AuthShell>
    );
  }
  if (state.isError) {
    return (
      <AuthShell>
        <AuthCard><AuthNotice>Cannot reach the gateway. Check that RRouter is running.</AuthNotice>
          <Button className="mt-3" onClick={() => void state.refetch()}>Try again</Button></AuthCard>
      </AuthShell>
    );
  }
  const data = state.data;
  if (!data) return null;
  if (!data.initialized) return <Navigate to="/setup/admin" replace />;
  if (!data.user && !adminToken()) return <Navigate to={signInPath(location)} replace />;
  return <>{children}</>;
}

export function RequireAdmin({ children }: { children: ReactNode }) {
  const state = useAuthState();
  const admin = useIsAdmin();
  if (state.isLoading) return null;
  if (!admin) return <Navigate to="/usage/overview" replace state={adminRequiredState} />;
  return <>{children}</>;
}
