import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { api, adminToken, setAdminToken } from "../../lib/api";
import {
  Button,
  ErrorNote,
  Field,
  Input,
  PageHeader,
  Select,
  Toggle,
  Segmented,
} from "../../components/ui";
import { SettingRow } from "../../components/molecules/SettingRow";
import { HeroTile, Tile, TileGrid } from "../../components/molecules/Tile";
import { useIsAdmin, useUpdateMe } from "../../lib/queries";
import { GATEWAY_SETTINGS_KEY, useGatewaySettings, type Brand } from "./gateway-settings";
import { GuardArt, LockArt } from "../../components/hero-art";
import { SaveBar } from "./save-bar";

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

const PANES: ReadonlyArray<{ id: SecurityPane; label: string }> = [
  { id: "account", label: "Your account" },
  { id: "gateway", label: "Guardrail" },
];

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
        tabs={isAdmin ? <Segmented options={PANES} value={pane} onChange={setPane} ariaLabel="Security sections" /> : undefined}
      />

      {notice ? (
        <p className="mb-2.5 px-2 text-small text-[var(--color-pos)]" role="status">
          {notice}
        </p>
      ) : null}

      {showAccount ? (
        <TileGrid>
          <HeroTile
            tone="violet"
            title="Your password"
            detail="Changing it signs out every other device you use."
            art={<LockArt />}
          />
          {isAdmin ? (
            <Tile
              title="Admin token"
              aside={hasAdminToken ? "In use in this tab" : "Not in use"}
              span="col-span-12 min-[1180px]:col-span-4"
            >
              <p className="mb-4 text-small text-muted text-pretty">
                {hasAdminToken
                  ? "This tab also sends RROUTER_ADMIN_TOKEN with its requests. It is forgotten when you close the tab."
                  : "If this gateway asks for RROUTER_ADMIN_TOKEN, enter it here. It stays in this tab only."}
              </p>
              {hasAdminToken ? (
                <Button
                  variant="danger"
                  className="mt-auto self-start"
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
                  className="mt-auto inline-flex h-10 max-sm:h-11 items-center self-start rounded-xl bg-surface-2 px-4 text-body font-medium text-fg transition-colors hover:bg-surface-3"
                >
                  Use an admin token
                </Link>
              )}
            </Tile>
          ) : null}
          <Tile title="Change password">
            <div className="grid gap-4 md:grid-cols-2">
              <Field label="Current password">
                <Input
                  type="password"
                  size="lg"
                  value={current}
                  onChange={setCurrent}
                  ariaLabel="current password"
                  autoComplete="current-password"
                />
              </Field>
              <Field label="New password" hint="At least 12 characters.">
                <Input
                  type="password"
                  size="lg"
                  value={next}
                  onChange={setNext}
                  ariaLabel="new password"
                  autoComplete="new-password"
                />
              </Field>
            </div>
            <Button
              variant="primary"
              className="mt-4 self-end"
              disabled={update.isPending || current === "" || next.length < 12}
              onClick={savePassword}
            >
              {update.isPending ? "Saving…" : "Change password"}
            </Button>
          </Tile>
        </TileGrid>
      ) : null}

      {showGuardrail ? (
        <TileGrid>
          <HeroTile
            tone="coral"
            title={stored?.guardrail_url ? "Guardrail is on" : "Guardrail is off"}
            detail="Your own service can allow, block or redact each request before it leaves."
            art={<GuardArt on={Boolean(stored?.guardrail_url)} />}
          />
          <Tile title="How it works" span="col-span-12 min-[1180px]:col-span-4">
            <p className="text-small text-muted text-pretty">
              RRouter sends the prompt to your address and waits for an answer. It applies to every team, key and
              session on this gateway. Streamed replies are only checked before they start.
            </p>
            <code className="mt-auto block rounded-xl bg-surface-2 px-3 py-2.5 font-mono text-small text-fg">
              {'{"action":"allow|block|redact"}'}
            </code>
          </Tile>
          <Tile title="Your service" span="col-span-12 md:col-span-7">
            <div className="grid gap-4">
              <Field
                label="Address"
                hint="Leave it empty to turn the guardrail off."
                error={urlValid ? undefined : "Start with http:// or https:// and leave out spaces."}
              >
                <Input
                  type="url"
                  size="lg"
                  value={guardrailUrl}
                  onChange={(value) => edit(() => setGuardrailUrl(value))}
                  ariaLabel="guardrail hook URL"
                  autoComplete="off"
                  placeholder="https://guardrail.internal/check"
                />
              </Field>
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="Check">
                  <Select
                    className="h-11"
                    ariaLabel="guardrail stage"
                    value={mode}
                    onChange={(value) => edit(() => setMode(value as GuardrailMode))}
                  >
                    <option value="pre">Prompts</option>
                    <option value="post">Replies</option>
                    <option value="both">Prompts and replies</option>
                  </Select>
                </Field>
                <Field
                  label="Wait at most (ms)"
                  hint={`${MIN_TIMEOUT_MS} to ${MAX_TIMEOUT_MS.toLocaleString()}`}
                  error={timeoutValid ? undefined : "Enter whole milliseconds in this range."}
                >
                  <Input
                    type="number"
                    size="lg"
                    value={timeoutMs}
                    onChange={(value) => edit(() => setTimeoutMs(value))}
                    ariaLabel="guardrail timeout in milliseconds"
                    invalid={!timeoutValid}
                  />
                </Field>
              </div>
            </div>
          </Tile>
          <Tile title="Trust and failures" span="col-span-12 md:col-span-5">
            <div className="grid gap-4">
              <Field
                label="Shared secret"
                hint={
                  stored?.guardrail_secret_set
                    ? "One is stored. Type a new one to replace it."
                    : "Sent as the x-guardrail-secret header. Never shown again."
                }
              >
                <Input
                  type="password"
                  size="lg"
                  value={secret}
                  onChange={(value) => edit(() => setSecret(value))}
                  ariaLabel="guardrail shared secret"
                  autoComplete="new-password"
                  placeholder={stored?.guardrail_secret_set ? "unchanged" : "optional"}
                  disabled={clearSecret}
                />
              </Field>
              {stored?.guardrail_secret_set ? (
                <SettingRow label="Remove the stored secret">
                  <Toggle
                    checked={clearSecret}
                    onChange={(value) => edit(() => setClearSecret(value))}
                    label="Remove the stored secret"
                  />
                </SettingRow>
              ) : null}
              <SettingRow
                label="Let requests through if it fails"
                detail={failOpen ? "A timeout or error does not stop traffic." : "A timeout or error blocks the request."}
              >
                <Toggle
                  checked={failOpen}
                  onChange={(value) => edit(() => setFailOpen(value))}
                  label="Let requests through if the guardrail fails"
                />
              </SettingRow>
            </div>
          </Tile>
          <SaveBar status={guardrailDirty ? "Unsaved changes" : guardrailNote ?? "Everything is saved"}>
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
              {savingGuardrail ? "Saving…" : "Save guardrail"}
            </Button>
          </SaveBar>
        </TileGrid>
      ) : null}

      {failure ? (
        <div className="mt-2.5">
          <ErrorNote error={failure} title="Could not change password" />
        </div>
      ) : null}

      {guardrailError ? (
        <div className="mt-2.5">
          <ErrorNote error={guardrailError} title="Could not save the guardrail" />
        </div>
      ) : null}
    </>
  );
}
