import { useState, type FormEvent } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { ApiError, setAdminToken, verifyAdminToken } from "../../lib/api";
import { AuthActions, AuthCard, AuthField, AuthInput, AuthNotice, AuthPrimary, AuthShell, AuthTitle } from "../../components/auth-form";
import { Button } from "../../components/ui";
import { safeNext } from "./sign-in";

export default function TokenSignIn() {
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const next = safeNext(params.get("next"));
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const value = token.trim();
    if (!value || busy) return;
    setBusy(true);
    setFailure(null);
    try {
      await verifyAdminToken(value);
      setAdminToken(value);
      navigate(next, { replace: true });
    } catch (error: unknown) {
      setFailure(
        error instanceof ApiError && (error.status === 401 || error.status === 403)
          ? "Invalid admin token. Check RROUTER_ADMIN_TOKEN or sign in as a user."
          : "Could not verify the admin token. Check the gateway connection and try again.",
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <AuthShell>
      <AuthCard>
        <AuthTitle
          title="Use an admin token"
          lead="For automation and break-glass access when user sign-in is unavailable. The token stays in this tab."
        />
        <form onSubmit={submit} className="flex flex-col gap-5">
          <AuthField
            label="Admin token"
            htmlFor="admin-token"
            hint="The value of RROUTER_ADMIN_TOKEN on this gateway."
          >
            <AuthInput
              id="admin-token"
              type="password"
              value={token}
              onChange={setToken}
              autoComplete="off"
              disabled={busy}
              invalid={Boolean(failure)}
            />
          </AuthField>
          {failure ? <AuthNotice>{failure}</AuthNotice> : null}
          <AuthActions
            secondary={
              <Button size="lg" onClick={() => navigate("/sign-in", { replace: true })}>
                Back to sign in
              </Button>
            }
          >
            <AuthPrimary disabled={busy || token.trim() === ""}>
              {busy ? "Checking…" : "Use token"}
            </AuthPrimary>
          </AuthActions>
        </form>
        <p className="mt-5 text-center text-caption text-faint">
          A wrong token is rejected by the API; sign in as a user instead.
        </p>
      </AuthCard>
    </AuthShell>
  );
}
