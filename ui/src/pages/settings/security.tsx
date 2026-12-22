import { useEffect, useState, type ComponentType } from "react";
import { Link } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Key, Password, ShieldCheck } from "@phosphor-icons/react";
import { api, adminToken, setAdminToken } from "../../lib/api";
import {
  Button,
  ErrorNote,
  Field,
  Input,
  PageHeader,
  Select,
  Toggle,
} from "../../components/ui";
import { useIsAdmin, useUpdateMe } from "../../lib/queries";
import { cx } from "../../lib/cx";
import { GATEWAY_SETTINGS_KEY, useGatewaySettings, type Brand } from "./gateway-settings";

type GuardrailMode = "pre" | "post" | "both";
type SecurityPane = "account" | "gateway";

type GuardrailSettings = {
  guardrail_url?: string | null;
  guardrail_mode?: GuardrailMode;
  guardrail_timeout_ms?: number;
  guardrail_fail_open?: boolean;
  guardrail_secret_set?: boolean;
};

const MIN_TIMEOUT_MS = 50;
const MAX_TIMEOUT_MS = 30_000;

const PANES: Array<{
  id: SecurityPane;
  label: string;
  hint: string;
  icon: ComponentType<{ size?: number; weight?: "bold" | "regular" }>;
}> = [
  { id: "account", label: "Account & Token", hint: "your password and this tab's admin token", icon: Password },
  { id: "gateway", label: "Gateway Guardrails", hint: "gateway-wide content hook", icon: ShieldCheck },
];

function PaneSwitcher({
  pane,
  onChange,
}: {
  pane: SecurityPane;
  onChange: (next: SecurityPane) => void;
}) {
  return (
    <div role="tablist" aria-label="Security sections" className="flex flex-wrap gap-1 pb-px">
      {PANES.map((item) => {
        const active = item.id === pane;
        const Icon = item.icon;
        return (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={active}
            aria-label={item.label}
            title={item.hint}
            onClick={() => onChange(item.id)}
            className={cx(
              "inline-flex items-center gap-1.5 rounded-t-lg border-b-2 px-3 py-2 text-caption font-semibold transition-colors",
              active
                ? "border-bgw-primary bg-bgw-primary-soft/60 text-bgw-primary"
                : "border-transparent text-bgw-muted hover:bg-bgw-subtle hover:text-bgw-ink",
            )}
          >
            <Icon size={14} weight={active ? "bold" : "regular"} />
            {item.label}
          </button>
        );
      })}
    </div>
  );
}

export default function SecuritySettings() {
  const update = useUpdateMe();
  const client = useQueryClient();
  const isAdmin = useIsAdmin();
  const settings = useGatewaySettings();
  const stored = settings.data as (Brand & GuardrailSettings) | undefined;
  const [pane, setPane] = useState<SecurityPane>("account");
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const [hasAdminToken, setHasAdminToken] = useState(() => adminToken() !== null);
  const [guardrailUrl, setGuardrailUrl] = useState("");
  const [mode, setMode] = useState<GuardrailMode>("pre");
  const [timeoutMs, setTimeoutMs] = useState("1500");
  const [failOpen, setFailOpen] = useState(true);
  const [secret, setSecret] = useState("");
  const [clearSecret, setClearSecret] = useState(false);
  const [guardrailDirty, setGuardrailDirty] = useState(false);
  const [savingGuardrail, setSavingGuardrail] = useState(false);
  const [guardrailNote, setGuardrailNote] = useState<string | null>(null);
  const [guardrailError, setGuardrailError] = useState<unknown>(null);

  useEffect(() => {
    if (!stored || guardrailDirty) return;
    setGuardrailUrl(stored.guardrail_url ?? "");
    setMode(stored.guardrail_mode ?? "pre");
    setTimeoutMs(String(stored.guardrail_timeout_ms ?? 1500));
    setFailOpen(stored.guardrail_fail_open !== false);
  }, [stored, guardrailDirty]);

  const savePassword = () => {
    setFailure(null);
    setNotice(null);
    update.mutate(
      { current_password: current, new_password: next },
      {
        onSuccess: () => {
          setCurrent("");
          setNext("");
          setNotice("Password changed. Other sessions were signed out.");
        },
        onError: setFailure,
      },
    );
  };

  const parsedTimeout = Number(timeoutMs);
  const timeoutValid =
    Number.isInteger(parsedTimeout) &&
    parsedTimeout >= MIN_TIMEOUT_MS &&
    parsedTimeout <= MAX_TIMEOUT_MS;
  const urlValue = guardrailUrl.trim();
  const urlValid = urlValue === "" || /^https?:\/\/[^\s]+$/.test(urlValue);

  const edit = (apply: () => void) => {
    apply();
    setGuardrailDirty(true);
    setGuardrailNote(null);
    setGuardrailError(null);
  };

  const saveGuardrail = async () => {
    setSavingGuardrail(true);
    setGuardrailError(null);
    setGuardrailNote(null);
    const patch: Record<string, unknown> = {
      guardrail_url: urlValue === "" ? null : urlValue,
      guardrail_mode: mode,
      guardrail_timeout_ms: parsedTimeout,
      guardrail_fail_open: failOpen,
    };
    if (clearSecret) {
      patch.guardrail_secret = null;
    } else if (secret !== "") {
      patch.guardrail_secret = secret;
    }
    try {
      await api.put("/api/settings", patch);
      setSecret("");
      setClearSecret(false);
      setGuardrailDirty(false);
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
      setGuardrailNote("Guardrail callout saved.");
    } catch (error) {
      setGuardrailError(error);
    } finally {
      setSavingGuardrail(false);
    }
  };

  const showAccount = !isAdmin || pane === "account";
  const showGuardrail = isAdmin && pane === "gateway";

  return (
    <>
      <PageHeader
        title="Security"
        subtitle={
          isAdmin
            ? "Your own account first; gateway-wide policy kept apart from it."
            : "Your password. Gateway policy is managed by an administrator."
        }
        tabs={isAdmin ? <PaneSwitcher pane={pane} onChange={setPane} /> : undefined}
      />

      {notice ? (
        <p className="mb-4 text-small text-[var(--color-pos)]" role="status">
          {notice}
        </p>
      ) : null}

      {showAccount ? (
        <div className="grid gap-4 lg:grid-cols-12">
          <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5 lg:col-span-7">
            <div className="flex items-start justify-between gap-2">
              <div>
                <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                  <Password size={14} weight="bold" className="text-bgw-primary" />
                  Password
                </h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  Changing it signs out every other session.
                </p>
              </div>
            </div>
            <div className="mt-4 flex max-w-[420px] flex-col gap-4">
              <Field label="Current password">
                <Input
                  type="password"
                  value={current}
                  onChange={setCurrent}
                  ariaLabel="current password"
                  autoComplete="current-password"
                />
              </Field>
              <Field label="New password" hint="At least 12 characters. Other sessions end.">
                <Input
                  type="password"
                  value={next}
                  onChange={setNext}
                  ariaLabel="new password"
                  autoComplete="new-password"
                />
              </Field>
              <div className="flex justify-end">
                <Button
                  variant="primary"
                  disabled={update.isPending || current === "" || next.length < 12}
                  onClick={savePassword}
                >
                  {update.isPending ? "saving…" : "Change password"}
                </Button>
              </div>
            </div>
          </section>

          {isAdmin ? (
            <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5 lg:col-span-5">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                  <Key size={14} weight="bold" className="text-bgw-primary" />
                  Admin token
                </h2>
                <span
                  className={cx(
                    "rounded-full px-2 py-0.5 text-caption font-medium",
                    hasAdminToken
                      ? "bg-bgw-sage-soft text-bgw-sage"
                      : "bg-bgw-subtle text-bgw-muted",
                  )}
                >
                  {hasAdminToken ? "stored in this tab" : "not stored"}
                </span>
              </div>
              <p className="mt-3 text-small leading-relaxed text-bgw-muted">
                {hasAdminToken ? (
                  <>
                    This tab is calling the admin API with{" "}
                    <code className="font-mono text-caption text-bgw-ink">RROUTER_ADMIN_TOKEN</code>{" "}
                    instead of, or alongside, your sign-in. The token lives in session storage and
                    is discarded when the tab closes.
                  </>
                ) : (
                  <>
                    No admin token is stored. A deployment that requires{" "}
                    <code className="font-mono text-caption text-bgw-ink">RROUTER_ADMIN_TOKEN</code>{" "}
                    can authenticate this tab with it; the token stays in session storage.
                  </>
                )}
              </p>
              <div className="mt-4 border-t border-bgw-border pt-3">
                {hasAdminToken ? (
                  <Button
                    variant="danger"
                    onClick={() => {
                      setAdminToken(null);
                      setHasAdminToken(false);
                      setNotice("Admin token forgotten for this tab.");
                    }}
                  >
                    Forget token
                  </Button>
                ) : (
                  <Link
                    to="/sign-in/token"
                    className="inline-flex h-8 items-center rounded-lg border border-bgw-border bg-bgw-elevated px-3 text-label-lg text-bgw-ink transition-colors hover:border-bgw-strong hover:bg-bgw-subtle"
                  >
                    Use an admin token
                  </Link>
                )}
              </div>
            </section>
          ) : null}
        </div>
      ) : null}

      {showGuardrail ? (
        <div className="grid gap-4 lg:grid-cols-12">
          <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5 lg:col-span-8">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div>
                <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                  <ShieldCheck size={14} weight="bold" className="text-bgw-primary" />
                  Guardrail callout
                </h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  One hook evaluated before dispatch and, outside streaming, after completion.
                </p>
              </div>
              <span
                className={cx(
                  "rounded-full px-2 py-0.5 text-caption font-medium",
                  stored?.guardrail_url
                    ? "bg-bgw-sage-soft text-bgw-sage"
                    : "bg-bgw-subtle text-bgw-muted",
                )}
              >
                {stored?.guardrail_url ? "configured" : "off"}
              </span>
            </div>

            <div className="mt-4 flex max-w-[620px] flex-col gap-4">
              <p className="text-small leading-relaxed text-bgw-muted">
                RRouter posts the prompt to this URL before dispatch and, outside streaming, the
                completion afterwards. The hook answers{" "}
                <code className="font-mono text-caption text-bgw-ink">
                  {'{"action":"allow|block|redact"}'}
                </code>
                . Leave the URL empty to turn the callout off. Streaming requests only get the
                pre-hook.
              </p>
              <Field label="Hook URL" hint="http or https. Empty turns the callout off.">
                <Input
                  type="url"
                  value={guardrailUrl}
                  onChange={(value) => edit(() => setGuardrailUrl(value))}
                  ariaLabel="guardrail hook URL"
                  autoComplete="off"
                  placeholder="https://guardrail.internal/check"
                />
              </Field>
              <div className="flex flex-wrap gap-4">
                <div className="min-w-[180px] flex-1">
                  <Field label="Stage">
                    <Select
                      ariaLabel="guardrail stage"
                      value={mode}
                      onChange={(value) => edit(() => setMode(value as GuardrailMode))}
                    >
                      <option value="pre">pre</option>
                      <option value="post">post</option>
                      <option value="both">both</option>
                    </Select>
                  </Field>
                </div>
                <div className="min-w-[180px] flex-1">
                  <Field
                    label="Timeout (ms)"
                    hint={`${MIN_TIMEOUT_MS}–${MAX_TIMEOUT_MS}`}
                    error={timeoutValid ? undefined : "whole milliseconds in range"}
                  >
                    <Input
                      type="number"
                      value={timeoutMs}
                      onChange={(value) => edit(() => setTimeoutMs(value))}
                      ariaLabel="guardrail timeout in milliseconds"
                      invalid={!timeoutValid}
                    />
                  </Field>
                </div>
              </div>
              <Field
                label="Shared secret"
                hint={
                  stored?.guardrail_secret_set
                    ? "A secret is stored. Type a new one to replace it, or clear it below."
                    : "Sent as the x-guardrail-secret header. Never returned by the API."
                }
              >
                <Input
                  type="password"
                  value={secret}
                  onChange={(value) => edit(() => setSecret(value))}
                  ariaLabel="guardrail shared secret"
                  autoComplete="new-password"
                  placeholder={stored?.guardrail_secret_set ? "unchanged" : "optional"}
                  disabled={clearSecret}
                />
              </Field>
              {stored?.guardrail_secret_set ? (
                <Toggle
                  checked={clearSecret}
                  onChange={(value) => edit(() => setClearSecret(value))}
                  label="Remove the stored secret"
                />
              ) : null}
              <Toggle
                checked={failOpen}
                onChange={(value) => edit(() => setFailOpen(value))}
                label="Fail open when the hook times out or errors"
              />
              <div className="flex flex-wrap items-center justify-between gap-4 border-t border-bgw-border pt-3">
                <span className="text-caption text-bgw-muted">
                  {guardrailNote ?? (guardrailDirty ? "unsaved changes" : "saved")}
                </span>
                <Button
                  variant="primary"
                  disabled={
                    savingGuardrail ||
                    !timeoutValid ||
                    !urlValid ||
                    (!guardrailDirty && secret === "" && !clearSecret)
                  }
                  onClick={saveGuardrail}
                >
                  {savingGuardrail ? "saving…" : "Save guardrail"}
                </Button>
              </div>
            </div>
          </section>

          <aside className="rounded-2xl border border-bgw-border bg-bgw-elevated p-5 lg:col-span-4">
            <h2 className="text-body font-bold text-bgw-ink">Where this applies</h2>
            <p className="mt-1 text-caption leading-relaxed text-bgw-muted">
              Gateway-wide: every request from every team, key and session on this deployment —
              not just yours. Account security lives in Account &amp; Token.
            </p>
            <ul className="mt-3 flex flex-col gap-2 border-t border-bgw-border pt-3 text-caption text-bgw-muted">
              <li className="flex items-center justify-between gap-2">
                <span>stage</span>
                <span className="font-mono text-bgw-ink">{mode}</span>
              </li>
              <li className="flex items-center justify-between gap-2">
                <span>timeout</span>
                <span className="font-mono text-bgw-ink tnum">{timeoutMs} ms</span>
              </li>
              <li className="flex items-center justify-between gap-2">
                <span>on error</span>
                <span className="font-mono text-bgw-ink">{failOpen ? "fail open" : "fail closed"}</span>
              </li>
            </ul>
          </aside>
        </div>
      ) : null}

      {failure ? (
        <div className="mt-4">
          <ErrorNote error={failure} title="Could not change password" />
        </div>
      ) : null}

      {guardrailError ? (
        <div className="mt-4">
          <ErrorNote error={guardrailError} title="Could not save the guardrail" />
        </div>
      ) : null}
    </>
  );
}
