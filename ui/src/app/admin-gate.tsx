import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { ApiError, setAdminToken, verifyAdminToken } from "../lib/api";

export function AdminGate({
  onUnlock,
  onSignIn,
  initialError = null,
}: {
  onUnlock: () => void;
  onSignIn?: () => void;
  initialError?: string | null;
}) {
  const client = useQueryClient();
  const [token, setToken] = useState("");
  const [error, setError] = useState<string | null>(initialError);
  const [busy, setBusy] = useState(false);

  const submit = async () => {
    const value = token.trim();
    if (!value || busy) return;
    setBusy(true);
    setError(null);
    try {
      await verifyAdminToken(value);
      setAdminToken(value);
      await client.invalidateQueries();
      onUnlock();
    } catch (e) {
      setAdminToken(null);
      setError(
        e instanceof ApiError && (e.status === 401 || e.status === 403)
          ? "Invalid admin token. Check RROUTER_ADMIN_TOKEN or sign in as a user."
          : e instanceof Error
            ? e.message
            : String(e),
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex min-h-full items-center justify-center bg-bg px-4 py-10">
      <form
        className="w-full max-w-[420px] rounded-[var(--radius-card)] border border-line bg-surface p-6"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <div className="flex items-center gap-2.5">
          <img
            src={`${import.meta.env.BASE_URL}logo-light.png`}
            alt=""
            width={26}
            height={26}
            className="h-[26px] w-[26px]"
          />
          <span className="text-lead font-semibold">Admin token required</span>
        </div>
        <p className="mt-2 text-body text-muted">
          This gateway was started with <span className="font-mono text-small">RROUTER_ADMIN_TOKEN</span>.
          Paste it to manage providers, keys and models from this browser. It is kept for this
          tab only.
        </p>
        <label className="mt-5 flex flex-col gap-1.5">
          <span className="text-caption font-medium uppercase tracking-[0.08em] text-faint">Token</span>
          <input
            type="password"
            value={token}
            onChange={(e) => setToken(e.target.value)}
            autoFocus
            disabled={busy}
            aria-label="admin token"
            className="h-9 w-full rounded-lg border border-line bg-surface-2 px-2.5 font-mono text-body text-fg placeholder:text-faint focus:border-[var(--color-accent)]/60 focus:outline-none"
            placeholder="the value of RROUTER_ADMIN_TOKEN"
          />
        </label>
        {error ? <p role="alert" className="mt-3 text-small text-neg">{error}</p> : null}
        <div className="mt-5 flex items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <Link
              to="/sign-in"
              onClick={() => {
                setAdminToken(null);
                onSignIn?.();
              }}
              className="text-small font-medium text-accent-text underline underline-offset-4 hover:text-fg"
            >
              Sign in
            </Link>
            <a href="/health" className="text-small text-faint underline underline-offset-4 hover:text-fg">
              gateway health
            </a>
          </div>
          <button
            type="submit"
            disabled={busy || token.trim().length === 0}
            className="inline-flex h-9 items-center rounded-lg bg-accent px-4 text-body font-semibold text-[var(--color-accent-ink)] disabled:opacity-40"
          >
            {busy ? "Checking…" : "Unlock"}
          </button>
        </div>
      </form>
    </div>
  );
}

export const ADMIN_REQUIRED_NOTICE = "That page needs an administrator.";

export type AdminRequiredState = { adminRequired: true };

export const adminRequiredState: AdminRequiredState = Object.freeze({ adminRequired: true });

export function isAdminRequiredState(state: unknown): boolean {
  return (
    typeof state === "object" &&
    state !== null &&
    (state as { adminRequired?: unknown }).adminRequired === true
  );
}

export function AdminRequiredNotice({ onDismiss }: { onDismiss: () => void }) {
  return (
    <div
      role="status"
      className="mb-4 flex flex-wrap items-center justify-between gap-x-4 gap-y-2 rounded-[var(--radius-card)] border border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] px-4 py-3 text-body text-[var(--color-warn-ink)]"
    >
      <span>{ADMIN_REQUIRED_NOTICE}</span>
      <button
        type="button"
        onClick={onDismiss}
        className="shrink-0 rounded-[var(--radius-input)] border border-[var(--color-warn-line)] bg-surface px-2.5 py-1 text-small font-semibold text-fg transition-colors hover:border-[var(--color-warn)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
      >
        Dismiss
      </button>
    </div>
  );
}
