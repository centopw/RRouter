import { Checkbox } from "../../components/atoms";
import { useState, type FormEvent } from "react";
import { Navigate, useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { ApiError } from "../../lib/api";
import { apiCode, setupAdmin } from "../../lib/auth";
import { qk, useAuthState } from "../../lib/queries";
import {
  AuthActions,
  AuthCard,
  AuthField,
  AuthInput,
  AuthNotice,
  AuthPrimary,
  AuthShell,
  AuthTitle,
  PasswordField,
  RecoveryCodes,
} from "../../components/auth-form";
import { Button } from "../../components/ui";
import { Heading } from "../../components/atoms";

/** A1 first run, then A2 recovery codes. The setup code proves control of the machine. */
export default function SetupAdmin() {
  const state = useAuthState();
  const client = useQueryClient();
  const navigate = useNavigate();
  const [code, setCode] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<{ message: string; field?: string } | null>(null);
  const [codes, setCodes] = useState<string[] | null>(null);
  const [stored, setStored] = useState(false);

  if (state.data?.initialized && codes === null && !busy) {
    return <Navigate to={state.data.user ? "/" : "/sign-in"} replace />;
  }

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setFailure(null);
    setupAdmin({ setup_code: code.trim(), name: name.trim(), email: email.trim(), password })
      .then((result) => {
        setCodes(result.recovery_codes);
        setPassword("");
        setCode("");
        client.setQueryData(qk.authState, {
          initialized: true,
          setup_code_required: false,
          signup: "invite_only",
          user: result.user,
        });
        void client.invalidateQueries({ queryKey: qk.authState });
      })
      .catch((error: unknown) => {
        const message = error instanceof Error ? error.message : String(error);
        const failureCode = error instanceof ApiError ? apiCode(error) : "";
        const field =
          failureCode === "setup_code_invalid"
            ? "setup_code"
            : failureCode === "invalid_email"
              ? "email"
              : failureCode === "password_too_short"
                ? "password"
                : failureCode === "invalid_name"
                  ? "name"
                  : undefined;
        setFailure({ message, field });
      })
      .finally(() => setBusy(false));
  };

  if (codes !== null) {
    return (
      <AuthShell width={540}>
        <AuthCard>
          <AuthTitle
            title="Save your recovery codes"
            lead="Store these codes in your password manager. Each code can reset your password once."
          />
          <RecoveryCodes codes={codes} />
          <div className="mt-4">
            <Checkbox checked={stored} onChange={setStored} label="I saved my recovery codes" />
          </div>
          <AuthActions>
            <AuthPrimary type="button" disabled={!stored} onClick={() => navigate("/setup", { replace: true })}>
              Continue to setup
            </AuthPrimary>
          </AuthActions>
        </AuthCard>
      </AuthShell>
    );
  }

  if (state.isLoading || state.isError) {
    return <AuthShell><AuthCard>
      <AuthTitle title={state.isError ? "Cannot reach the gateway" : "Checking gateway setup…"} />
      {state.isError && <Button onClick={() => void state.refetch()}>Try again</Button>}
    </AuthCard></AuthShell>;
  }

  const canSubmit =
    code.trim().length > 0 && name.trim().length > 0 && email.trim().length > 0 && password.length >= 12;

  return (
    <AuthShell width={896}>
      <div className="grid items-start gap-5 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.25fr)] lg:gap-12">
        <aside className="pt-2 lg:pt-8">
          <h2 className="text-title font-semibold tracking-tight">Set up your gateway</h2>
          <p className="mt-2 max-w-[34ch] text-body text-muted">Create the owner account, then connect your first provider and send a request.</p>
          <div className="mt-5 border-l-2 border-accent-text pl-4">
            <Heading level={3} className="text-body font-semibold">Find your setup code</Heading>
            <p className="mt-1 max-w-[36ch] text-small leading-relaxed text-muted">Open the terminal or container logs where RRouter started. Look for <code className="font-mono text-fg">Setup code: XXXX-XXXX</code>.</p>
          </div>
        </aside>
        <AuthCard>
          <AuthTitle
            title="Create your owner account"
            lead="Use this email and password to sign in to the dashboard."
          />
          <form onSubmit={submit} className="flex flex-col gap-4">
            <AuthField
              label="Setup code"
              htmlFor="setup-code"
              problem={failure?.field === "setup_code" ? failure.message : null}
            >
              <AuthInput
                id="setup-code"
                value={code}
                onChange={setCode}
                autoComplete="off"
                ariaLabel="setup code"
                disabled={busy}
              />
            </AuthField>
            <AuthField
              label="Full name"
              htmlFor="setup-name"
              problem={failure?.field === "name" ? failure.message : null}
            >
              <AuthInput
                id="setup-name"
                value={name}
                onChange={setName}
                autoComplete="name"
                disabled={busy}
              />
            </AuthField>
            <AuthField
              label="Email"
              htmlFor="setup-email"
              problem={failure?.field === "email" ? failure.message : null}
            >
              <AuthInput
                id="setup-email"
                type="email"
                value={email}
                onChange={setEmail}
                autoComplete="username"
                disabled={busy}
              />
            </AuthField>
            <PasswordField
              id="setup-password"
              label="Password"
              value={password}
              onChange={setPassword}
              autoComplete="new-password"
              disabled={busy}
              problem={failure?.field === "password" ? failure.message : null}
            />
            {failure && !failure.field ? <AuthNotice>{failure.message}</AuthNotice> : null}
            <AuthActions>
              <AuthPrimary disabled={!canSubmit || busy}>
                {busy ? "Creating…" : "Create admin account"}
              </AuthPrimary>
            </AuthActions>
          </form>
        </AuthCard>


      </div>
    </AuthShell>
  );
}
