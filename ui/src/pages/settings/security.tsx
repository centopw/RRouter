import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { api, adminToken, setAdminToken } from "../../lib/api";
import {
  Button,
  Card,
  CardHeader,
  ErrorNote,
  Field,
  Input,
  PageHeader,
  Select,
  Toggle,
} from "../../components/ui";
import { useUpdateMe } from "../../lib/queries";
import { GATEWAY_SETTINGS_KEY, useGatewaySettings, type Brand } from "./gateway-settings";

type GuardrailMode = "pre" | "post" | "both";

type GuardrailSettings = {
  guardrail_url?: string | null;
  guardrail_mode?: GuardrailMode;
  guardrail_timeout_ms?: number;
  guardrail_fail_open?: boolean;
  guardrail_secret_set?: boolean;
};

const MIN_TIMEOUT_MS = 50;
const MAX_TIMEOUT_MS = 30_000;

export default function SecuritySettings() {
  const update = useUpdateMe();
  const client = useQueryClient();
  const settings = useGatewaySettings();
  const stored = settings.data as (Brand & GuardrailSettings) | undefined;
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
  const urlValid =
    urlValue === "" || /^https?:\/\/[^\s]+$/.test(urlValue);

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

  return (
    <>
      <PageHeader
        title="Security"
        subtitle="Your password, the admin token this tab is holding, and the guardrail callout."
      />

      {notice ? (
        <p className="mb-4 text-small text-[var(--color-pos)]" role="status">
          {notice}
        </p>
      ) : null}

      <Card>
        <CardHeader title="Password" />
        <div className="flex max-w-[420px] flex-col gap-4 px-5 pb-5">
          <Field label="current password">
            <Input
              type="password"
              value={current}
              onChange={setCurrent}
              ariaLabel="current password"
              autoComplete="current-password"
            />
          </Field>
          <Field label="new password" hint="At least 12 characters. Other sessions end.">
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
      </Card>

      <Card className="mt-4">
        <CardHeader
          title="Admin token"
          action={
            <span className="text-caption text-faint">
              {hasAdminToken ? "stored in this tab" : "not stored"}
            </span>
          }
        />
        <div className="flex flex-wrap items-center justify-between gap-4 px-5 pb-5">
          <p className="max-w-[62ch] text-small leading-relaxed text-muted">
            {hasAdminToken ? (
              <>
                This tab is calling the admin API with <code className="font-mono text-caption text-fg">RROUTER_ADMIN_TOKEN</code>{" "}
                instead of, or alongside, your sign-in. The token lives in session storage and is
                discarded when the tab closes.
              </>
            ) : (
              <>
                No admin token is stored. A deployment that requires{" "}
                <code className="font-mono text-caption text-fg">RROUTER_ADMIN_TOKEN</code> can
                authenticate this tab with it; the token stays in session storage.
              </>
            )}
          </p>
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
              className="inline-flex h-8 items-center rounded-full border border-line bg-surface px-3 text-body text-fg transition-colors hover:border-line-strong hover:bg-surface-3"
            >
              Use an admin token
            </Link>
          )}
        </div>
      </Card>

      <Card className="mt-4">
        <CardHeader
          title="Guardrail callout"
          action={
            <span className="text-caption text-faint">
              {stored?.guardrail_url ? "configured" : "off"}
            </span>
          }
        />
        <div className="flex max-w-[620px] flex-col gap-4 px-5 pb-5">
          <p className="text-small leading-relaxed text-muted">
            RRouter posts the prompt to this URL before dispatch and, outside streaming, the
            completion afterwards. The hook answers{" "}
            <code className="font-mono text-caption text-fg">{"{\"action\":\"allow|block|redact\"}"}</code>.
            Leave the URL empty to turn the callout off. Streaming requests only get the pre-hook.
          </p>
          <Field label="hook URL" hint="http or https. Empty turns the callout off.">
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
              <Field label="stage">
                <Select
                  ariaLabel="guardrail stage"
                  value={mode}
                  onChange={(value) =>
                    edit(() => setMode(value as GuardrailMode))
                  }
                >
                  <option value="pre">pre</option>
                  <option value="post">post</option>
                  <option value="both">both</option>
                </Select>
              </Field>
            </div>
            <div className="min-w-[180px] flex-1">
              <Field
                label="timeout (ms)"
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
            label="shared secret"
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
          <div className="flex items-center justify-between gap-4">
            <span className="text-caption text-faint">
              {guardrailNote ??
                (guardrailDirty ? "unsaved changes" : "saved")}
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
      </Card>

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
