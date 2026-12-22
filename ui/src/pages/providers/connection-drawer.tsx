import { useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowsClockwise, Plus } from "@phosphor-icons/react";
import { HealthBadge } from "../../components/molecules/HealthBadge";
import {
  AlertBanner,
  Button,
  Dot,
  ErrorNote,
  Field,
  Input,
  Meter,
  Modal,
  Select,
  Toggle,
  cx,
} from "../../components/ui";
import {
  api,
  MAX_CONNECTION_NAME,
  type AccountQuotaRow,
  type AccountSubscription,
  type Connection,
  type Model,
  type ModelProvider,
  type Team,
} from "../../lib/api";
import { compact, ms } from "../../lib/format";
import { reenableConsequence } from "../../lib/refusal";
import { paceSentence } from "../usage/headline";
import { accountRisk } from "../usage/pace";
import { quotaBars, resetsIn } from "../usage/quota";
import { connectionLabel, derivedIdentifiers, isCustomConnection } from "../../lib/connection-label";
import {
  accountStatus,
  apiKeyReplacement,
  baseUrlProblem,
  codeProblemFor,
  CURRENCY_PRESETS,
  currencyCodeProblem,
  currencyHint,
  currencyPreset,
  currencyRateFor,
  currencySettingsDirty,
  credentialShapeOf,
  freeRpmProblem,
  intProblem,
  needsBaseUrlOverride,
  OTHER_CURRENCY,
  proxyProblem,
  subscriptionUnavailableText,
  unitsProblem,
  usdRateToUnits,
  useInvalidateProviders,
  type ConnectionTestResult,
} from "./types";

export function ConnectionDrawer({
  connection,
  spec,
  providers,
  display,
  quota,
  subscription,
  quotaLoaded,
  teams,
  isAdmin,
  testing,
  toggling,
  toggleError,
  lastTest,
  onTest,
  onToggle,
  onRemove,
  onClose,
  accounts,
  addable,
  models,
  modelsLoaded,
  probing,
  onProbeQuota,
  onAddAccount,
  onRemoveAccount,
  onSelectAccount,
}: {
  connection: Connection;
  spec?: ModelProvider;
  providers: ModelProvider[];
  display: string;
  quota?: AccountQuotaRow;
  subscription?: AccountSubscription;
  quotaLoaded: boolean;
  teams: Team[];
  isAdmin: boolean;
  testing: boolean;
  toggling: boolean;
  toggleError?: unknown;
  lastTest: ConnectionTestResult | null;
  onTest: () => void;
  onToggle: () => void;
  onRemove: () => void;
  onClose: () => void;
  accounts: Connection[];
  addable: Array<{ id: string; display: string; kind: "oauth" | "key" }>;
  models?: Model[];
  modelsLoaded: boolean;
  probing: boolean;
  onProbeQuota: () => void;
  onAddAccount: (providerId: string) => void;
  onRemoveAccount: (connection: Connection) => void;
  onSelectAccount: (connection: Connection) => void;
}) {
  const { invalidate } = useInvalidateProviders();

  const [name, setName] = useState(connection.name ?? "");
  const [code, setCode] = useState(spec?.code ?? "");
  const savedCode = useRef<string | null>(null);
  const [currency, setCurrency] = useState(spec?.currency ?? "USD");
  const [otherCurrency, setOtherCurrency] = useState(
    !currencyPreset(spec?.currency ?? "USD"),
  );
  const [units, setUnits] = useState(usdRateToUnits(spec?.usd_rate ?? 1));
  const [team, setTeam] = useState(connection.team_id ?? "");
  const [priority, setPriority] = useState(String(connection.priority));
  const [weight, setWeight] = useState(String(connection.weight));
  const [baseUrl, setBaseUrl] = useState(connection.base_url_override ?? "");
  const [proxy, setProxy] = useState("");
  const [clearProxy, setClearProxy] = useState(false);
  const [apiKey, setApiKey] = useState("");
  const [freeRpm, setFreeRpm] = useState(
    connection.free_rpm === null || connection.free_rpm === undefined
      ? ""
      : String(connection.free_rpm),
  );
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<unknown>(null);
  const [savedNotice, setSavedNotice] = useState<string | null>(null);

  useEffect(() => {
    if (touched) return;
    setName(connection.name ?? "");
    const storedCode = spec?.code ?? "";
    if (savedCode.current !== null) {
      if (storedCode === savedCode.current) {
        savedCode.current = null;
        setCode(storedCode);
      }
    } else {
      setCode(storedCode);
    }
    setCurrency(spec?.currency ?? "USD");
    setOtherCurrency(!currencyPreset(spec?.currency ?? "USD"));
    setUnits(usdRateToUnits(spec?.usd_rate ?? 1));
    setTeam(connection.team_id ?? "");
    setPriority(String(connection.priority));
    setWeight(String(connection.weight));
    setBaseUrl(connection.base_url_override ?? "");
    setApiKey("");
    setFreeRpm(
      connection.free_rpm === null || connection.free_rpm === undefined
        ? ""
        : String(connection.free_rpm),
    );
  }, [connection, spec, touched]);

  const label = connectionLabel(connection, display);
  const fallbackName = derivedIdentifiers(connection, display)[0]?.text ?? `${display} account`;
  const ownerTeamName =
    connection.team_id === null
      ? "Shared"
      : (teams.find((row) => row.id === connection.team_id)?.name ?? connection.team_id.slice(0, 8));

  const trimmedName = name.trim();
  const nameProblem =
    Array.from(trimmedName).length > MAX_CONNECTION_NAME
      ? `a name is limited to ${MAX_CONNECTION_NAME} characters`
      : null;
  const priorityProblem = intProblem(priority, -100, 100);
  const weightProblem = intProblem(weight, 1, 1000);
  const requiredBaseUrl = spec?.requires_base_url_override === true;
  const nextBaseUrl = baseUrl.trim();
  const baseProblem =
    connection.base_url_override && nextBaseUrl === ""
      ? "A saved base URL can be replaced but not cleared."
      : baseUrlProblem(baseUrl, requiredBaseUrl);

  const nextName = trimmedName === "" ? null : trimmedName;
  const nextTeam = team === "" ? null : team;
  const proxyEdit = clearProxy || proxy.trim() !== "";
  const proxyNext = clearProxy ? "" : proxy.trim();
  const proxyProblemText = proxyProblem(clearProxy ? "" : proxy);
  const freeRpmNext = freeRpm.trim() === "" ? null : Number(freeRpm.trim());
  const freeRpmProblemText = freeRpmProblem(freeRpm);
  const freeRpmDirty = freeRpmNext !== (connection.free_rpm ?? null);

  const codeEditable = spec !== undefined && !isCustomConnection(connection);
  const codeProblemText = codeEditable ? codeProblemFor(code, providers, spec.id) : null;
  const codeDirty = codeEditable && code.trim() !== spec.code;

  const currencyEditable = spec !== undefined;
  const currencyCode = currency.trim().toUpperCase();
  const preset = currencyPreset(currencyCode);
  const currencyChoice = otherCurrency ? OTHER_CURRENCY : (preset?.code ?? OTHER_CURRENCY);
  const currencyProblemText =
    currencyEditable && otherCurrency ? currencyCodeProblem(currencyCode) : null;
  const unitsProblemText =
    !currencyEditable || currencyCode === "USD" ? null : unitsProblem(units);
  const currencyDirty =
    currencyEditable &&
    currencySettingsDirty(currencyCode, units, spec.currency ?? "USD", spec.usd_rate ?? 1);

  const connectionDirty =
    nextName !== connection.name ||
    nextTeam !== connection.team_id ||
    nextBaseUrl !== (connection.base_url_override ?? "") ||
    priority.trim() !== String(connection.priority) ||
    weight.trim() !== String(connection.weight) ||
    proxyEdit ||
    apiKey.trim() !== "" ||
    freeRpmDirty;

  const dirty = connectionDirty || codeDirty || currencyDirty;

  const invalid =
    nameProblem !== null ||
    priorityProblem !== null ||
    weightProblem !== null ||
    baseProblem !== null ||
    proxyProblemText !== null ||
    freeRpmProblemText !== null ||
    codeProblemText !== null ||
    currencyProblemText !== null ||
    unitsProblemText !== null;

  const currentTest = lastTest && lastTest.id === connection.id ? lastTest : null;
  const status = accountStatus(connection, quota, subscription, spec ? [spec] : undefined);
  const refusal = status.kind === "refusal" ? status.refusal : null;

  const now = Date.now();
  const risk = subscription ? accountRisk(subscription, now) : null;
  const paceWarnings =
    risk?.windows.filter((entry) => entry.pace.state === "on_pace_to_hit") ?? [];
  const egressOpenByDefault = Boolean(
    connection.proxy || connection.free_rpm || connection.free_mode,
  );
  const showTeamField = teams.length > 0 || connection.team_id !== null;
  const quotaWindows = quotaBars(quota, subscription);
  const plan =
    spec?.kind === "oauth" || subscription
      ? "SUBSCRIPTION"
      : spec?.kind === "local"
        ? "FREE"
        : "PER 1M";
  const servedModels = (models ?? []).filter((model) => model.provider === connection.provider);

  const patchField = (updater: () => void) => {
    setTouched(true);
    setFailure(null);
    setSavedNotice(null);
    updater();
  };

  const save = async () => {
    if (!isAdmin || !dirty || invalid || busy) return;
    setBusy(true);
    setFailure(null);
    setSavedNotice(null);
    const credentials: Record<string, unknown> = {};
    if (nextBaseUrl !== (connection.base_url_override ?? "") && nextBaseUrl !== "") {
      credentials.base_url_override = nextBaseUrl;
    }
    if (proxyEdit) credentials.proxy = proxyNext;
    if (freeRpmDirty) credentials.free_rpm = freeRpmNext;
    try {
      if ((codeDirty || currencyDirty) && spec) {
        await api.patch<ModelProvider>(
          `/api/models/providers/${encodeURIComponent(spec.id)}`,
          {
            ...(codeDirty ? { code: code.trim() } : {}),
            ...(currencyDirty
              ? { currency: currencyCode, usd_rate: currencyRateFor(currencyCode, units) }
              : {}),
          },
        );
        if (codeDirty) savedCode.current = code.trim();
      }
      if (connectionDirty) {
        const keyReplacement = apiKeyReplacement(apiKey);
        await api.patch<Connection>(`/api/connections/${connection.id}`, {
          name: nextName,
          team_id: nextTeam,
          priority: Number(priority.trim()),
          weight: Number(weight.trim()),
          ...(proxyEdit ? { proxy: proxyNext } : {}),
          ...(freeRpmDirty ? { free_rpm: freeRpmNext } : {}),
          ...(Object.keys(credentials).length > 0 ? { credentials } : {}),
          ...(keyReplacement ?? {}),
        });
      }
      setTouched(false);
      setApiKey("");
      setProxy("");
      setClearProxy(false);
      invalidate();
      setSavedNotice(
        connectionDirty && (codeDirty || currencyDirty)
          ? "Connection and provider settings updated"
          : codeDirty || currencyDirty
            ? "Provider settings updated"
            : "Connection updated",
      );
    } catch (error) {
      if (savedCode.current !== null) invalidate();
      setFailure(error);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      title={display}
      description={`${label} · ${connection.id}`}
      variant="drawer"
      width="lg"
      open
      dirty={isAdmin && dirty}
      onClose={onClose}
      footer={({ requestClose }) =>
        isAdmin ? (
          <>
            <Button
              variant="danger"
              disabled={busy || dirty}
              title={
                dirty
                  ? "Save or discard your edits before removing this account."
                  : undefined
              }
              onClick={() => {
                requestClose();
                onRemove();
              }}
              className="mr-auto"
            >
              Remove
            </Button>
            <Button
              variant="primary"
              loading={busy}
              disabled={!dirty || invalid || busy}
              onClick={() => void save()}
            >
              {busy ? "Saving…" : "Save changes"}
            </Button>
          </>
        ) : undefined
      }
    >
      <div className="flex flex-col gap-4">
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-4">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <span className="rounded bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-ink">
              {spec?.code ?? connection.provider}
            </span>
            <span
              className={cx(
                "rounded px-2 py-0.5 font-mono text-caption font-semibold",
                plan === "SUBSCRIPTION"
                  ? "bg-bgw-primary-soft text-bgw-primary"
                  : plan === "FREE"
                    ? "bg-bgw-sage-soft text-bgw-sage"
                    : "bg-bgw-subtle text-bgw-ink",
              )}
            >
              {plan}
            </span>
            <HealthBadge
              status={status.health}
              label={status.label}
              tone={refusal ? refusal.tone : undefined}
              title={
                status.kind === "backoff"
                  ? `Backoff level ${connection.backoff_level}`
                  : undefined
              }
            />
          </div>
          {isAdmin && addable.length > 0 ? (
            <Button
              variant="primary"
              size="sm"
              onClick={() => onAddAccount(addable[0]!.id)}
              title={`Add another ${addable[0]!.display} ${addable[0]!.kind === "oauth" ? "OAuth account" : "API key"}.`}
            >
              <Plus size={13} aria-hidden />
              {addable[0]!.kind === "oauth" ? "Add OAuth account" : "Add API key"}
            </Button>
          ) : null}
        </div>

        <p className="text-caption text-bgw-muted">{credentialShapeOf(connection)}</p>

        {refusal ? (
          <AlertBanner tone={refusal.tone} title={refusal.title} className="mb-0">
            <p>{refusal.description}</p>
            <p className="mt-1.5">{refusal.fix}</p>
            <p className="mt-1.5 font-medium text-ink-soft">{reenableConsequence(refusal)}</p>
          </AlertBanner>
        ) : null}

        {connection.last_error ? (
          <AlertBanner tone="neg" title="Last upstream error" className="mb-0">
            <div className="break-words font-mono text-caption text-[var(--color-neg-ink)]">
              {connection.last_error}
            </div>
          </AlertBanner>
        ) : null}


        <section className="flex flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div>
              <h3 className="text-body font-bold text-bgw-ink">Subscription Quota Windows</h3>
              <p className="mt-0.5 text-caption text-bgw-muted">
                {subscription?.plan
                  ? `${subscription.plan} · live meters from this account`
                  : "Live meters reported by the upstream account."}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <span
                className={cx(
                  "rounded-full px-2 py-0.5 text-caption font-medium",
                  quotaWindows.length > 0
                    ? "bg-bgw-sage-soft text-bgw-sage"
                    : "bg-bgw-amber-soft text-bgw-amber",
                )}
              >
                {quotaWindows.length > 0 ? "Tracked" : "Probe pending"}
              </span>
              {isAdmin ? (
                <Button
                  variant="secondary"
                  size="sm"
                  loading={probing}
                  disabled={probing}
                  onClick={onProbeQuota}
                >
                  <ArrowsClockwise size={13} aria-hidden />
                  Run quota probe
                </Button>
              ) : null}
            </div>
          </div>
          {quotaWindows.length > 0 ? (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              {quotaWindows.map((bar) => {
                const reset = resetsIn(bar.resets_at);
                return (
                  <div
                    key={bar.id}
                    className="flex flex-col gap-2 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5"
                  >
                    <div className="flex items-center justify-between gap-2 text-caption">
                      <span className="min-w-0 truncate font-mono text-caption text-bgw-muted">
                        {bar.label}
                      </span>
                      <span className="shrink-0 font-mono font-bold tabular-nums text-bgw-ink">
                        {Math.round(bar.percent)}%
                      </span>
                    </div>
                    <Meter
                      percent={bar.percent}
                      label={`${bar.label}, ${Math.round(bar.percent)}% used`}
                    />
                    <span className="text-caption tabular-nums text-bgw-muted">
                      {reset || bar.detail}
                    </span>
                  </div>
                );
              })}
            </div>
          ) : (
            <p className="text-caption text-bgw-muted">
              {subscription?.error
                ? subscriptionUnavailableText(subscription.error)
                : quotaLoaded
                  ? "No quota window is reported for this account."
                  : "Loading quota windows…"}
            </p>
          )}
          {paceWarnings.length > 0 ? (
            <ul className="flex flex-col gap-1 text-caption text-[var(--color-warn)] tnum">
              {paceWarnings.map((entry) => {
                const line = paceSentence(entry.pace, now);
                if (!line) return null;
                return (
                  <li key={entry.window.id}>
                    {entry.window.label}: {line}
                  </li>
                );
              })}
            </ul>
          ) : null}
        </section>

        {isAdmin ? (
          <>
            <section className="flex flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
              <div>
                <h3 className="text-body font-bold text-bgw-ink">Routing Configuration</h3>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  Priority, failover behavior, and egress for this account.
                </p>
              </div>
          <section className="flex flex-col gap-2 rounded-xl border border-bgw-border bg-bgw-elevated p-4">
            <div className="flex items-center justify-between gap-3">
              <div className="min-w-0">
                <span className="block text-body font-bold text-bgw-ink">Enabled</span>
                <p className="text-caption text-muted">
                  {connection.is_active
                    ? "Traffic can route to this account."
                    : "Excluded from routing until you enable it."}
                </p>
              </div>
              <Toggle
                checked={connection.is_active}
                onChange={onToggle}
                label={
                  connection.is_active ? `Disable ${label}` : `Enable ${label} and clear its backoff`
                }
                disabled={toggling || busy}
                size="md"
              />
            </div>
            {toggleError ? (
              <ErrorNote
                error={toggleError}
                title={
                  connection.is_active
                    ? "Could not disable this account"
                    : "Could not enable this account"
                }
                onRetry={onToggle}
                className="px-2.5 py-1.5"
              />
            ) : null}
            {!connection.is_active && refusal ? (
              <Button
                variant="secondary"
                size="sm"
                loading={toggling}
                disabled={toggling || busy}
                onClick={onToggle}
                className="self-start"
              >
                Re-enable refused account…
              </Button>
            ) : null}
            <Button
              variant="secondary"
              loading={testing}
              disabled={testing || busy}
              onClick={onTest}
              className="self-start"
            >
              {testing ? "Testing…" : "Test connection"}
            </Button>
            {currentTest ? (
              <span role="status" className="flex min-w-0 items-center gap-2 text-small tnum">
                <Dot tone={currentTest.ok ? "pos" : "neg"} />
                <span
                  className={
                    currentTest.ok ? "text-[var(--color-pos)]" : "text-[var(--color-neg)]"
                  }
                >
                  {currentTest.ok
                    ? `works · ${currentTest.status} · ${ms(currentTest.latency_ms)}`
                    : `failed${currentTest.status ? ` · ${currentTest.status}` : ""}${currentTest.error ? ` · ${currentTest.error}` : ""}`}
                </span>
              </span>
            ) : null}
          </section>
            <section className="flex flex-col gap-4">
              <h3 className="text-caption font-bold text-bgw-muted">
                {showTeamField ? "Routing &amp; team" : "Routing"}
              </h3>
              <p className="text-small leading-relaxed text-muted">
                {team.length === 0
                  ? "Everyone can route here. "
                  : "Only this team's keys route here. "}
                Accounts with lower priority are tried first. Accounts sharing a priority balance
                traffic by weight — the sharing rule only applies under{" "}
                <span className="font-mono text-caption text-fg">RROUTER_STRATEGY=weighted</span>.
              </p>
              {showTeamField ? (
                <Field
                  label="Owner team"
                  hint="Team accounts serve only that team's keys; shared serves instance-wide keys."
                >
                  <Select
                    value={team}
                    onChange={(value) => patchField(() => setTeam(value))}
                    ariaLabel="connection team"
                    disabled={busy}
                  >
                    <option value="">Shared / instance-wide</option>
                    {teams.map((row) => (
                      <option key={row.id} value={row.id}>
                        {row.name}
                      </option>
                    ))}
                  </Select>
                </Field>
              ) : null}
              <div className="grid grid-cols-2 gap-3">
                <Field
                  label="Priority"
                  hint="Lower numbers are tried first (−100…100)"
                  error={priorityProblem ?? undefined}
                >
                  <Input
                    type="number"
                    value={priority}
                    onChange={(value) => patchField(() => setPriority(value))}
                    ariaLabel="connection priority"
                    className="tnum"
                    disabled={busy}
                  />
                </Field>
                <Field
                  label="Traffic share (weight)"
                  hint="Share among equal-priority accounts (1…1000); weighted strategy only"
                  error={weightProblem ?? undefined}
                >
                  <Input
                    type="number"
                    value={weight}
                    onChange={(value) => patchField(() => setWeight(value))}
                    ariaLabel="connection weight"
                    className="tnum"
                    disabled={busy}
                  />
                </Field>
              </div>
            </section>

            <details
              open={egressOpenByDefault}
              className="rounded-xl border border-bgw-border bg-bgw-elevated"
            >
              <summary className="flex cursor-pointer list-none items-center justify-between gap-3 rounded-xl px-3 py-2.5 text-body font-medium text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]">
                <span>Egress &amp; free mode</span>
                <span className="text-caption font-normal text-faint">
                  {connection.proxy ? "proxy set" : "proxy · free-mode cap"}
                </span>
              </summary>
              <div className="flex flex-col gap-4 border-t border-bgw-border px-3 py-3">
                <p className="text-caption leading-relaxed text-muted">
                  A proxy set here applies to every upstream request this account makes, including
                  token refresh. The dashboard only ever displays it masked.
                </p>

                <Field
                  label="Egress proxy"
                  optional
                  hint={
                    clearProxy
                      ? "Saving removes the proxy: this account connects directly again."
                      : connection.proxy
                        ? "Saved already — leave empty to keep it, or type a new URL to replace it."
                        : "scheme://[user:pass@]host[:port] — http, https, socks5 or socks5h."
                  }
                  error={proxyProblemText ?? undefined}
                  aside={
                    connection.proxy ? (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() =>
                          patchField(() => {
                            setClearProxy((value) => !value);
                            setProxy("");
                          })
                        }
                        className="text-caption text-muted underline underline-offset-2 hover:text-fg disabled:opacity-50"
                      >
                        {clearProxy ? "keep proxy" : "clear proxy"}
                      </button>
                    ) : null
                  }
                >
                  <Input
                    value={proxy}
                    onChange={(value) => patchField(() => setProxy(value))}
                    placeholder={
                      connection.proxy ?? (clearProxy ? "" : "http://user:pass@10.0.0.1:8080")
                    }
                    ariaLabel="connection egress proxy"
                    mono
                    disabled={busy || clearProxy}
                  />
                </Field>

                {connection.proxy ? (
                  <p className="text-caption leading-relaxed text-faint">
                    Saved proxy{" "}
                    <span className="font-mono text-muted">{connection.proxy}</span>
                    {clearProxy ? " — will be removed when this drawer saves." : " (masked)."}
                  </p>
                ) : null}

                <Field
                  label="Free-mode requests per minute"
                  optional
                  hint="Proactive cap for this account. Empty uses the free-mode default."
                  error={freeRpmProblemText ?? undefined}
                >
                  <Input
                    type="number"
                    value={freeRpm}
                    onChange={(value) => patchField(() => setFreeRpm(value))}
                    placeholder="default"
                    ariaLabel="connection free-mode requests per minute"
                    className="tnum"
                    disabled={busy}
                  />
                </Field>
              </div>
            </details>
            </section>
            <section className="flex flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
              <div>
                <h3 className="text-body font-bold text-bgw-ink">Endpoint &amp; pricing</h3>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  Name, credentials, currency and the upstream origin this account routes to.
                </p>
              </div>
            <section className="flex flex-col gap-4">
              <h3 className="text-small font-semibold text-fg">Identity &amp; endpoint</h3>
              <Field
                label="Name"
                hint={`${MAX_CONNECTION_NAME} characters at most; empty falls back to “${fallbackName}”`}
                error={nameProblem ?? undefined}
                aside={
                  name.trim() !== "" ? (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => patchField(() => setName(""))}
                      className="text-caption text-muted underline underline-offset-2 hover:text-fg disabled:opacity-50"
                    >
                      clear name
                    </button>
                  ) : null
                }
              >
                <Input
                  value={name}
                  onChange={(value) => patchField(() => setName(value))}
                  placeholder={fallbackName}
                  ariaLabel="connection name"
                  disabled={busy}
                />
              </Field>

              {codeEditable ? (
                <Field
                  label="Provider code"
                  hint={`The shorthand model references use instead of the provider id. Shared by every ${display} account.`}
                  error={codeProblemText ?? undefined}
                >
                  <Input
                    value={code}
                    onChange={(value) => patchField(() => setCode(value))}
                    placeholder={spec.id}
                    ariaLabel="provider code"
                    mono
                    disabled={busy}
                  />
                </Field>
              ) : null}

              {currencyEditable ? (
                <Field
                  label="Pricing currency"
                  hint={currencyHint(currencyCode, units)}
                  error={currencyProblemText ?? unitsProblemText ?? undefined}
                >
                  <div className="flex flex-col gap-2">
                    <Select
                      value={currencyChoice}
                      onChange={(next) =>
                        patchField(() => {
                          if (next === OTHER_CURRENCY) {
                            if (!otherCurrency) {
                              setOtherCurrency(true);
                              if (preset) {
                                setCurrency("");
                                setUnits("");
                              }
                            }
                            return;
                          }
                          setOtherCurrency(false);
                          setCurrency(next);
                          setUnits(String(currencyPreset(next)?.units ?? 1));
                        })
                      }
                      ariaLabel="pricing currency"
                      disabled={busy}
                      invalid={currencyProblemText !== null}
                    >
                      {CURRENCY_PRESETS.map((option) => (
                        <option key={option.code} value={option.code}>
                          {option.code}
                        </option>
                      ))}
                      <option value={OTHER_CURRENCY}>Other…</option>
                    </Select>
                    {otherCurrency ? (
                      <Input
                        value={currency}
                        onChange={(value) => patchField(() => setCurrency(value))}
                        placeholder="AUD"
                        ariaLabel="pricing currency code"
                        mono
                        disabled={busy}
                        invalid={currencyProblemText !== null}
                      />
                    ) : null}
                    {currencyCode === "USD" ? null : (
                      <div className="flex items-center gap-2 text-small text-muted">
                        <span className="whitespace-nowrap">1 USD =</span>
                        <div className="w-36">
                          <Input
                            value={units}
                            onChange={(value) => patchField(() => setUnits(value))}
                            placeholder="26000"
                            ariaLabel="units of the currency per 1 USD"
                            mono
                            disabled={busy}
                            invalid={unitsProblemText !== null}
                          />
                        </div>
                        <span className="truncate">{currencyCode || "units"}</span>
                      </div>
                    )}
                  </div>
                </Field>
              ) : null}

              <Field
                label={requiredBaseUrl ? "Resource base URL (required)" : "Base URL override"}
                hint={
                  connection.base_url_override
                    ? "Saved overrides can be replaced here, not removed — this is where the account routes."
                    : requiredBaseUrl
                      ? `${display} names your deployment, so this account must point at its own resource.`
                      : "Optional origin override for regional, self-hosted or proxy endpoints."
                }
                error={baseProblem ?? undefined}
              >
                <Input
                  value={baseUrl}
                  onChange={(value) => patchField(() => setBaseUrl(value))}
                  placeholder={spec?.base_url_example ?? "https://api.example.com/v1"}
                  ariaLabel="connection base url"
                  mono
                  disabled={busy}
                />
              </Field>

              {connection.has_api_key ? (
                <Field
                  label="Replace API key"
                  optional
                  hint="Stored encrypted. Leave empty to keep the current key. Test it after saving to confirm it works."
                >
                  <Input
                    value={apiKey}
                    onChange={(value) => patchField(() => setApiKey(value))}
                    type="password"
                    autoComplete="off"
                    placeholder="leave empty to keep the current key"
                    ariaLabel="replacement api key"
                  />
                </Field>
              ) : null}
            </section>

            </section>
          </>
        ) : (
          <section className="flex flex-col gap-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <h3 className="text-body font-bold text-bgw-ink">Routing</h3>
          <dl className="grid grid-cols-2 gap-3 text-small">
            <div>
              <dt className="text-caption text-faint">Account label</dt>
              <dd className="mt-0.5 font-medium text-fg">{label}</dd>
            </div>
            <div>
              <dt className="text-caption text-faint">Owner scope</dt>
              <dd className="mt-0.5 font-medium text-fg">{ownerTeamName}</dd>
            </div>
            <div>
              <dt className="text-caption text-faint">Priority · weight</dt>
              <dd className="mt-0.5 font-medium text-fg tnum">
                p{connection.priority} · w{connection.weight}
              </dd>
            </div>
            <div>
              <dt className="text-caption text-faint">Connection ID</dt>
              <dd className="mt-0.5 break-all font-mono text-caption text-fg">
                {connection.id}
              </dd>
            </div>
            {connection.base_url_override ? (
              <div className="col-span-2">
                <dt className="text-caption text-faint">Base URL override</dt>
                <dd className="mt-0.5 break-all font-mono text-caption text-fg">
                  {connection.base_url_override}
                </dd>
              </div>
            ) : null}
          </dl>
          </section>
        )}

        <section className="flex flex-col overflow-hidden rounded-2xl border border-bgw-border bg-bgw-surface">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-bgw-border px-5 py-3.5">
            <div>
              <h3 className="text-body font-bold text-bgw-ink">
                Connected Accounts ({accounts.length})
              </h3>
              <p className="mt-0.5 text-caption text-bgw-muted">
                Add multiple sessions to rotate automatically before hitting provider caps.
              </p>
            </div>
            {isAdmin && addable.length > 0 ? (
              <Button
                variant="secondary"
                size="sm"
                onClick={() => onAddAccount(addable[0]!.id)}
              >
                <Plus size={13} aria-hidden />
                {addable[0]!.kind === "oauth" ? "Add OAuth account" : "Add API key"}
              </Button>
            ) : null}
          </div>
          <div className="flex flex-col gap-2 p-4">
            {accounts.map((account) => {
              const rowStatus =
                account.id === connection.id
                  ? status
                  : accountStatus(account, undefined, undefined, spec ? [spec] : undefined);
              return (
                <div
                  key={account.id}
                  className={cx(
                    "flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-bgw-elevated p-4",
                    account.id === connection.id ? "border-bgw-strong" : "border-bgw-border",
                  )}
                >
                  <div className="flex min-w-0 items-start gap-3">
                    <span className="mt-1 flex shrink-0">
                      <HealthBadge status={rowStatus.health} label={rowStatus.label} />
                    </span>
                    <div className="min-w-0">
                      <div className="flex min-w-0 flex-wrap items-center gap-2 text-caption font-bold text-bgw-ink">
                        <span className="min-w-0 truncate">
                          {account.name ??
                            derivedIdentifiers(account, display)[0]?.text ??
                            `${display} account`}
                        </span>
                        {account.id === connection.id ? (
                          <span className="rounded bg-bgw-primary-soft px-1.5 py-0.5 font-mono text-caption font-semibold text-bgw-primary">
                            editing
                          </span>
                        ) : null}
                        {!account.is_active ? (
                          <span className="rounded bg-bgw-subtle px-1.5 py-0.5 font-mono text-caption text-bgw-muted">
                            off
                          </span>
                        ) : null}
                      </div>
                      <div className="mt-0.5 min-w-0 truncate font-mono text-caption text-bgw-muted">
                        {account.id.slice(0, 8)} · priority {account.priority} · weight{" "}
                        {account.weight} · {rowStatus.label}
                      </div>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-caption">
                    {isAdmin && account.id !== connection.id ? (
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => onSelectAccount(account)}
                      >
                        Edit
                      </Button>
                    ) : null}
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled
                      title="Tokens refresh automatically on the next request; this build exposes no manual refresh endpoint."
                    >
                      Refresh token
                    </Button>
                    {isAdmin ? (
                      <Button
                        variant="danger"
                        size="sm"
                        disabled={dirty}
                        title={dirty ? "Save or discard your edits first." : undefined}
                        onClick={() => onRemoveAccount(account)}
                      >
                        Disconnect
                      </Button>
                    ) : null}
                  </div>
                </div>
              );
            })}
          </div>
        </section>

        <section className="flex flex-col overflow-hidden rounded-2xl border border-bgw-border bg-bgw-surface">
          <div className="flex flex-wrap items-center justify-between gap-3 border-b border-bgw-border px-5 py-3.5">
            <h3 className="text-body font-bold text-bgw-ink">
              Served Models
              {modelsLoaded ? ` (${servedModels.length})` : ""}
            </h3>
            <Link
              to={`/models?provider=${encodeURIComponent(connection.provider)}`}
              onClick={onClose}
              className="font-mono text-caption text-bgw-muted underline-offset-2 hover:text-bgw-ink hover:underline"
            >
              Prefix: {spec?.code ?? connection.provider}/
            </Link>
          </div>
          {!modelsLoaded ? (
            <p className="px-5 py-3 text-caption text-bgw-muted">Loading models…</p>
          ) : servedModels.length === 0 ? (
            <p className="px-5 py-3 text-caption text-bgw-muted">
              No models are listed for this provider yet.
            </p>
          ) : (
            <div className="flex flex-col divide-y divide-bgw-border text-caption font-mono tabular-nums">
              {servedModels.slice(0, 5).map((model) => (
                <div
                  key={model.ref}
                  className="flex flex-wrap items-center justify-between gap-3 px-5 py-2.5 hover:bg-bgw-elevated"
                >
                  <span className="min-w-0 truncate font-semibold text-bgw-ink">
                    {model.ref}
                  </span>
                  <span className="shrink-0 text-bgw-muted">
                    {model.context ? `${compact(model.context)} ctx` : model.source}
                  </span>
                </div>
              ))}
            </div>
          )}
          {servedModels.length > 5 ? (
            <Link
              to={`/models?provider=${encodeURIComponent(connection.provider)}`}
              onClick={onClose}
              className="border-t border-bgw-border px-5 py-2.5 text-caption font-medium text-bgw-primary underline-offset-2 hover:underline"
            >
              Show all {servedModels.length} models →
            </Link>
          ) : null}
        </section>


        {needsBaseUrlOverride(connection, spec ? [spec] : undefined) && !isAdmin ? (
          <p className="text-small text-muted">
            This account cannot route until an administrator sets its resource base URL.
          </p>
        ) : null}
      </div>
      {savedNotice ? (
        <p role="status" className="mt-4 text-small text-muted">
          {savedNotice}
        </p>
      ) : null}
      {failure ? (
        <div className="mt-4">
          <ErrorNote error={failure} />
        </div>
      ) : null}
    </Modal>
  );
}
