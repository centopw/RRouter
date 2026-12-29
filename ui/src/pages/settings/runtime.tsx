import { useId, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api } from "../../lib/api";
import { useSystem } from "../../lib/queries";
import {
  Button,
  ErrorNote,
  Field,
  Input,
  PageHeader,
  Toggle,
  Segmented,
} from "../../components/ui";
import { KpiTile } from "../../components/molecules/KpiTile";
import { SettingRow } from "../../components/molecules/SettingRow";
import { HERO_PRIMARY, HeroTile, Tile, TileGrid } from "../../components/molecules/Tile";
import { UpdateCard } from "../../components/update-card";
import { uptime } from "../../lib/format";
import { GATEWAY_SETTINGS_KEY, useGatewaySettings, type Brand } from "./gateway-settings";
import {
  SUGGESTED_CAPTURE_DAYS,
  effectiveCapture,
  retentionHeadline,
  retentionOrigin,
  retentionWarning,
  saveNotice,
  type CaptureRetention,
} from "./capture-retention";
import {
  MAX_RETENTION_DAYS,
  RETENTION_STATUS_KEY,
  captureCleanupLine,
  dayError,
  draftDiffers,
  draftFrom,
  dueLine,
  errorText,
  lastRunLine,
  latestRun,
  limitLine,
  parseDays,
  patchFrom,
  relative,
  removedText,
  sameDays,
  sweepOutcome,
  tookText,
  useRetentionStatus,
  type LimitKind,
  type RetentionDraft,
  type RetentionStatus,
  type StoredRetention,
  type SweepReport,
} from "./cleanup-status";
import { CaptureArt, HistoryArt, PulseArt } from "../../components/hero-art";
import { SaveBar } from "./save-bar";

type RuntimeTab = "system" | "capture" | "history";

const TABS: ReadonlyArray<{ id: RuntimeTab; label: string }> = [
  { id: "system", label: "System" },
  { id: "capture", label: "Request capture" },
  { id: "history", label: "History" },
];

type SettingsState = "loading" | "error" | "ready";

type CaptureSettings = {
  capture_bodies?: boolean;
  capture_retention_days?: number | null;
  context_analytics?: boolean;
};

type HistorySettings = StoredRetention;

function asText(value: number | null | undefined): string {
  return typeof value === "number" ? String(value) : "";
}

function describeDays(days: number | null): string {
  if (days === null) return "kept for the usage window";
  return days === 0 ? "kept until deleted by hand" : `kept ${days} days`;
}

export default function RuntimeSettings() {
  const system = useSystem();
  const settings = useGatewaySettings();
  const status = useRetentionStatus();
  const client = useQueryClient();
  const [tab, setTab] = useState<RuntimeTab>("system");

  const [savingCapture, setSavingCapture] = useState(false);
  const [savingContextAnalytics, setSavingContextAnalytics] = useState(false);
  const [captureError, setCaptureError] = useState<unknown>(null);
  const [captureNote, setCaptureNote] = useState<string | null>(null);
  const [savingCaptureDays, setSavingCaptureDays] = useState(false);
  const [savingRetention, setSavingRetention] = useState(false);
  const [retentionError, setRetentionError] = useState<unknown>(null);
  const [retentionNote, setRetentionNote] = useState<string | null>(null);
  const [sweepBusy, setSweepBusy] = useState(false);
  const [sweepNote, setSweepNote] = useState<string | null>(null);
  const [sweepError, setSweepError] = useState<unknown>(null);
  const [draft, setDraft] = useState<RetentionDraft | null>(null);
  const [captureRetention, setCaptureRetention] = useState("");
  const captureHintId = useId();
  const contextAnalyticsHintId = useId();

  const counts = system.data?.counts;
  const version = system.data?.version ?? "—";

  const blob = settings.data as (Brand & CaptureSettings & HistorySettings) | undefined;
  const settingsState: SettingsState =
    blob !== undefined ? "ready" : settings.isError ? "error" : "loading";
  const captureOn = blob?.capture_bodies === true;
  const contextAnalyticsOn = blob?.context_analytics ?? true;

  const [baseline, setBaseline] = useState<RetentionDraft | null>(null);
  const [captureBaseline, setCaptureBaseline] = useState<string | null>(null);

  const storedDraft = blob ? draftFrom(blob) : null;
  const storedCaptureDays = blob ? asText(blob.capture_retention_days) : null;
  const captureDaysDirty =
    captureBaseline !== null && !sameDays(captureRetention, captureBaseline);

  if (blob && storedDraft && baseline === null) {
    setBaseline(storedDraft);
    setDraft(storedDraft);
  } else if (
    storedDraft &&
    draft !== null &&
    baseline !== null &&
    !draftDiffers(draft, baseline) &&
    draftDiffers(storedDraft, baseline)
  ) {
    setBaseline(storedDraft);
    setDraft(storedDraft);
  }

  if (storedCaptureDays !== null) {
    if (captureBaseline === null) {
      setCaptureBaseline(storedCaptureDays);
      setCaptureRetention(storedCaptureDays);
    } else if (!captureDaysDirty && !sameDays(storedCaptureDays, captureBaseline)) {
      setCaptureBaseline(storedCaptureDays);
      setCaptureRetention(storedCaptureDays);
    }
  }

  const captureDaysError = dayError(captureRetention);
  const nowSec = Math.floor(Date.now() / 1000);
  const statusState: SettingsState =
    status.data !== undefined ? "ready" : status.isError ? "error" : "loading";
  const retention = status.data ? effectiveCapture(status.data.limits.captures) : null;
  const foreverWarning = retention ? retentionWarning(retention, captureOn) : null;
  const draftDays = parseDays(captureRetention);
  const draftRetention: CaptureRetention | null =
    typeof draftDays === "number" ? effectiveCapture({ days: draftDays, source: "settings" }) : null;
  const inForce = (kind: LimitKind): string | undefined =>
    status.data ? `In force: ${limitLine(status.data.limits[kind])}` : undefined;
  const dayErrors = draft
    ? {
        usage: dayError(draft.usage_retention_days),
        attempts: dayError(draft.attempts_retention_days),
        audit: dayError(draft.audit_retention_days),
        logs: dayError(draft.system_log_retention_days),
      }
    : null;
  const retentionInvalid =
    dayErrors !== null && Object.values(dayErrors).some((message) => message !== undefined);
  const retentionDirty =
    draft !== null && baseline !== null && draftDiffers(draft, baseline);
  const storedChanged =
    retentionDirty &&
    baseline !== null &&
    storedDraft !== null &&
    draftDiffers(storedDraft, baseline);
  const captureStoredChanged =
    captureDaysDirty &&
    captureBaseline !== null &&
    storedCaptureDays !== null &&
    !sameDays(storedCaptureDays, captureBaseline);

  const reloadSavedRetention = () => {
    if (!storedDraft) return;
    setDraft(storedDraft);
    setBaseline(storedDraft);
    setRetentionError(null);
    setRetentionNote(null);
  };

  const reloadSavedCaptureDays = () => {
    if (storedCaptureDays === null) return;
    setCaptureRetention(storedCaptureDays);
    setCaptureBaseline(storedCaptureDays);
    setCaptureError(null);
    setCaptureNote(null);
  };

  const settingsBlocked =
    settingsState === "error"
      ? "Settings did not load, so nothing can be saved."
      : settingsState === "loading"
        ? "Reading settings…"
        : null;

  const toggleCapture = async (next: boolean) => {
    const reseedDays = !captureDaysDirty;
    setSavingCapture(true);
    setCaptureError(null);
    setCaptureNote(null);
    try {
      const saved = await api.put<Brand>("/api/settings", { capture_bodies: next });
      client.setQueryData(GATEWAY_SETTINGS_KEY, saved);
      if (reseedDays) {
        const days = asText((saved as Brand & CaptureSettings).capture_retention_days);
        setCaptureRetention(days);
        setCaptureBaseline(days);
      }
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (e) {
      setCaptureError(e);
    } finally {
      setSavingCapture(false);
    }
  };

  const fillSuggestedDays = () => {
    setCaptureError(null);
    setCaptureNote(null);
    setCaptureRetention(String(SUGGESTED_CAPTURE_DAYS));
  };

  const toggleContextAnalytics = async (next: boolean) => {
    setSavingContextAnalytics(true);
    setCaptureError(null);
    setCaptureNote(null);
    try {
      const saved = await api.put<Brand>("/api/settings", { context_analytics: next });
      client.setQueryData<Brand>(GATEWAY_SETTINGS_KEY, (old) => ({
        ...(old ?? {}),
        ...(saved ?? {}),
        context_analytics: saved?.context_analytics ?? next,
      }));
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
      await client.invalidateQueries({ queryKey: ["context-waste"] });
    } catch (e) {
      setCaptureError(e);
    } finally {
      setSavingContextAnalytics(false);
    }
  };

  const saveCaptureDays = async () => {
    const days = parseDays(captureRetention);
    if (days === "invalid") return;
    setSavingCaptureDays(true);
    setCaptureError(null);
    setCaptureNote(null);
    try {
      const saved = await api.put<Brand>("/api/settings", { capture_retention_days: days });
      const merged = saved as Brand & CaptureSettings;
      client.setQueryData(GATEWAY_SETTINGS_KEY, saved);
      const storedDays = asText(merged.capture_retention_days);
      setCaptureRetention(storedDays);
      setCaptureBaseline(storedDays);
      setCaptureNote(`Saved — captured bodies are ${describeDays(days)}.`);
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (e) {
      setCaptureError(e);
    } finally {
      setSavingCaptureDays(false);
    }
  };

  const saveRetention = async () => {
    if (!draft || !baseline) return;
    const patch = patchFrom(draft, baseline);
    if (!patch) return;
    setSavingRetention(true);
    setRetentionError(null);
    setRetentionNote(null);
    try {
      const saved = await api.put<Brand>("/api/settings", patch);
      const merged = saved as Brand & HistorySettings;
      client.setQueryData(GATEWAY_SETTINGS_KEY, saved);
      const next = draftFrom(merged);
      setDraft(next);
      setBaseline(next);
      setRetentionNote("Saved.");
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (e) {
      setRetentionError(e);
    } finally {
      setSavingRetention(false);
    }
  };

  const sweepNow = async () => {
    setSweepBusy(true);
    setSweepNote(null);
    setSweepError(null);
    try {
      const report = await api.post<SweepReport>("/api/settings/retention/sweep");
      const outcome = sweepOutcome(report);
      setSweepNote(
        outcome.errors.length > 0
          ? `${outcome.removed}. Not finished: ${outcome.errors.join("; ")}.`
          : outcome.removed,
      );
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
      await client.invalidateQueries({ queryKey: RETENTION_STATUS_KEY });
    } catch (e) {
      setSweepError(e);
    } finally {
      setSweepBusy(false);
    }
  };

  return (
    <>
      <PageHeader
        title="Runtime"
        tabs={<Segmented options={TABS} value={tab} onChange={setTab} ariaLabel="Runtime sections" />}
      />

      {system.isError ? (
        <div className="mb-2.5">
          <ErrorNote error={system.error} onRetry={() => void system.refetch()} />
        </div>
      ) : null}

      {tab !== "system" && settingsState === "error" ? (
        <div className="mb-2.5">
          <ErrorNote error={settings.error} title="Settings did not load" onRetry={() => void settings.refetch()} />
        </div>
      ) : null}

      {tab === "system" ? (
        <>
          <TileGrid>
            <HeroTile
              tone="blue"
              title={system.data ? `Up ${uptime(system.data.uptime_secs)}` : "Gateway process"}
              detail={`RRouter ${version}, with ${system.data?.static_assets ? "the dashboard served from disk" : "the dashboard built in"}.`}
              art={<PulseArt />}
            />
            <Tile title="Startup settings" span="col-span-12 min-[1180px]:col-span-4">
              <dl className="grid gap-2.5 text-body">
                <Fact label="API keys" value={system.data ? (system.data.require_api_key ? "Required" : "Not required") : "—"} />
                <Fact label="Remote admin" value={system.data ? (system.data.allow_remote_admin ? "Allowed" : "This machine only") : "—"} />
                <Fact label="Master key" value={system.data?.master_key_source ?? "—"} />
              </dl>
            </Tile>
            <KpiTile className="col-span-6 md:col-span-3" value={counts?.active_connections ?? "—"} suffix={counts ? `of ${counts.connections}` : undefined} label="Accounts on" />
            <KpiTile className="col-span-6 md:col-span-3" value={counts?.api_keys ?? "—"} label="API keys" />
            <KpiTile className="col-span-6 md:col-span-3" value={counts ? counts.aliases + counts.combos : "—"} label="Aliases and combos" />
            <KpiTile className="col-span-6 md:col-span-3" value={counts?.disabled_models ?? "—"} label="Models turned off" />
            <UpdateCard />
          </TileGrid>
          <p className="mt-2.5 px-2 text-small text-muted text-pretty">
            Startup settings are set by environment variables when RRouter starts. See docs/CONFIG.md.
          </p>
        </>
      ) : null}

      {tab === "capture" ? (
        <TileGrid>
          <HeroTile
            tone={captureOn ? "coral" : "mint"}
            title={settingsState !== "ready" ? "Request capture" : captureOn ? "Capture is on" : "Capture is off"}
            detail={
              settingsState !== "ready"
                ? settingsState === "error" ? "Its state is unknown until settings load." : "Reading settings…"
                : captureOn
                  ? `Every prompt and reply is written to this gateway's database. ${retention ? retentionHeadline(retention) : "How long they are kept is unknown."}`
                  : "Prompts and replies are not stored on this gateway."
            }
            art={<CaptureArt on={captureOn} />}
          />
          <Tile title="What is stored" span="col-span-12 min-[1180px]:col-span-4" className="self-start">
            <ul className="grid gap-3 text-small text-muted">
              <li>
                <span className="font-semibold text-fg">Request bodies.</span> Prompts, system prompts and tool
                definitions, as readable text, up to 64 KiB each.
              </li>
              <li>
                <span className="font-semibold text-fg">Response bodies.</span> What the model sent back, streamed
                text included, up to 64 KiB each.
              </li>
              <li>
                <span className="font-semibold text-fg">Request headers.</span> All of them except{" "}
                <code className="font-mono">authorization</code>, <code className="font-mono">x-api-key</code>,{" "}
                <code className="font-mono">api-key</code>, <code className="font-mono">cookie</code> and{" "}
                <code className="font-mono">x-edge-key</code>, which are stored as{" "}
                <code className="font-mono">[redacted]</code>.
              </li>
            </ul>
            <p className="mt-4 rounded-xl bg-[var(--color-warn-tint)] px-3.5 py-3 text-small text-[var(--color-warn-ink)] text-pretty">
              A body is stored exactly as it was sent, private text included: customer data, pasted code, a key someone
              forgot to strip. Anyone who can open Usage, and anyone holding a copy of the database, can read it.
            </p>
          </Tile>
          <Tile title="What to record" span="col-span-12 md:col-span-5" className="self-start">
            <div className="grid gap-5">
              <SettingRow label="Prompts and replies" detailId={captureHintId} detail="Lets the request inspector show exactly what was sent and received.">
                <Toggle
                  checked={captureOn}
                  aria-describedby={captureHintId}
                  label={
                    settingsState === "ready"
                      ? "Capture request and response bodies"
                      : "Capture request and response bodies (unknown — settings did not load)"
                  }
                  disabled={savingCapture || settingsState !== "ready"}
                  onChange={(next) => void toggleCapture(next)}
                />
              </SettingRow>
              <SettingRow label="Context analytics" detailId={contextAnalyticsHintId} detail="Stores names, counts and sizes of tools and prompt sections, never their text. Used by Usage, Context.">
                <Toggle
                  checked={contextAnalyticsOn}
                  aria-describedby={contextAnalyticsHintId}
                  label={
                    settingsState === "ready"
                      ? "Context analytics"
                      : "Context analytics (unknown — settings did not load)"
                  }
                  disabled={savingContextAnalytics || settingsState !== "ready"}
                  onChange={(next) => void toggleContextAnalytics(next)}
                />
              </SettingRow>
            </div>
          </Tile>
          <Tile title="How long captures are kept" span="col-span-12 md:col-span-7">
            <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-1">
              <p className="text-lead font-semibold">
                {retention === null
                  ? "Unknown"
                  : captureDaysDirty && draftRetention !== null
                    ? `Now: ${retentionHeadline(retention)}`
                    : retentionHeadline(retention)}
              </p>
              {settingsState === "ready" && !captureOn ? (
                <span className="text-small text-muted">Takes effect once capture is on.</span>
              ) : null}
            </div>
            <p className="mt-1 max-w-[56ch] text-small text-muted text-pretty">
              {retention !== null
                ? retentionOrigin(retention)
                : statusState === "error"
                  ? "How long captures are kept is unknown: the clean-up status did not load."
                  : "Reading what the gateway keeps…"}
            </p>
            {foreverWarning && !(captureDaysDirty && draftRetention !== null) ? (
              <div
                role="alert"
                className="mt-4 rounded-xl bg-[var(--color-warn-tint)] px-4 py-3 text-small text-[var(--color-warn-ink)]"
              >
                <p className="font-semibold">{foreverWarning.title}</p>
                <p className="mt-1 max-w-[62ch] text-pretty">{foreverWarning.body}</p>
                <Button
                  className="mt-3"
                  variant="primary"
                  size="lg"
                  disabled={savingCaptureDays}
                  onClick={fillSuggestedDays}
                >
                  {foreverWarning.action}
                </Button>
              </div>
            ) : null}
            <div className="mt-5 grid gap-x-4 gap-y-2 sm:grid-cols-[minmax(0,15rem)_minmax(0,1fr)] sm:items-start">
              <Field
                label="Days to keep captures"
                hint="Empty follows the usage history. 0 keeps them until you delete them."
                error={captureDaysError}
              >
                <Input
                  type="number"
                  size="lg"
                  value={captureRetention}
                  onChange={setCaptureRetention}
                  placeholder={settingsState === "ready" ? "Same as usage history" : "Unknown"}
                  ariaLabel="captured bodies retention in days"
                  disabled={savingCaptureDays || settingsState !== "ready"}
                />
              </Field>
              <p className="text-small text-muted text-pretty sm:pt-1">
                {draftRetention !== null && captureDaysError === undefined ? saveNotice(draftRetention) : null}
              </p>
            </div>
            <p className="mt-4 text-small text-muted text-pretty">
              {statusState === "ready" && status.data
                ? `${captureCleanupLine(status.data, nowSec)}.`
                : statusState === "error"
                  ? "The last clean-up is unknown: its status did not load."
                  : null}
            </p>
          </Tile>
          <SaveBar
            status={
              captureStoredChanged ? (
                <span className="text-[var(--color-warn-ink)]">
                  Another admin changed this while you were editing. Saving replaces theirs.
                </span>
              ) : settingsBlocked ?? (captureDaysError ? "Fix the highlighted value to save." : captureDaysDirty ? "Unsaved changes" : captureNote ?? "Everything is saved")
            }
          >
            {captureStoredChanged ? (
              <Button className="max-sm:h-11" onClick={reloadSavedCaptureDays}>
                Load theirs
              </Button>
            ) : null}
            <Button
              variant="primary"
              className="max-sm:h-11"
              disabled={
                settingsState !== "ready" ||
                savingCaptureDays ||
                !captureDaysDirty ||
                captureDaysError !== undefined
              }
              onClick={() => void saveCaptureDays()}
            >
              {savingCaptureDays ? "Saving…" : "Save days"}
            </Button>
          </SaveBar>
        </TileGrid>
      ) : null}
      {tab === "capture" && captureError ? (
        <ErrorNote error={captureError} title="Could not save capture settings" className="mt-2.5" />
      ) : null}

      {tab === "history" ? (
        <TileGrid>
          <HeroTile
            tone="amber"
            title="Stored history"
            detail="Old records are deleted about once a day, and a due run starts within five minutes."
            art={<HistoryArt />}
          >
            <button
              type="button"
              className={HERO_PRIMARY}
              disabled={sweepBusy || status.data?.active === true}
              onClick={() => void sweepNow()}
            >
              {sweepBusy || status.data?.active === true ? "Cleaning up…" : "Clean up now"}
            </button>
          </HeroTile>
          <Tile title="Choosing days" span="col-span-12 min-[1180px]:col-span-4">
            <p className="text-small text-muted text-pretty">
              Empty follows the usage history. 0 keeps records until you delete them. The most is{" "}
              {MAX_RETENTION_DAYS.toLocaleString()} days.
            </p>
            <p className="mt-3 text-small text-muted text-pretty">
              Turning a record off stops new ones. It does not delete what is already stored.
            </p>
            {sweepNote ? (
              <p role="status" aria-live="polite" className="mt-auto pt-3 text-body font-medium first-letter:uppercase">{sweepNote}</p>
            ) : null}
          </Tile>
          <Tile title="Clean-up" span="col-span-12 min-[1180px]:col-span-8">
            {statusState === "ready" && status.data ? (
              <CleanupFacts status={status.data} nowSec={nowSec} />
            ) : (
              <p className="text-body text-muted">
                {statusState === "error"
                  ? "Clean-up status did not load, so the last run and the next one are unknown."
                  : "Reading clean-up status…"}
              </p>
            )}
          </Tile>
          {settingsState === "ready" && draft && dayErrors ? (
            <>
              <RetentionTile
                what="Usage, cost and quota"
                detail="Budgets, quotas and the Usage page read it, so it is always recorded."
                effective={inForce("usage")}
                value={draft.usage_retention_days}
                error={dayErrors.usage}
                onChange={(v) => setDraft({ ...draft, usage_retention_days: v })}
              />
              <RetentionTile
                what="Attempts"
                detail="Each try at a provider, with its model, result and time. Used by the request inspector."
                effective={inForce("attempts")}
                toggle={{
                  on: draft.record_attempts,
                  label: "record attempts",
                  onChange: (on) => setDraft({ ...draft, record_attempts: on }),
                }}
                value={draft.attempts_retention_days}
                error={dayErrors.attempts}
                onChange={(v) => setDraft({ ...draft, attempts_retention_days: v })}
              />
              <RetentionTile
                what="Audit log"
                detail="Sign-ins and changes made by admins, and the webhooks they send."
                effective={inForce("audit")}
                toggle={{
                  on: draft.record_audit,
                  label: "record audit events",
                  onChange: (on) => setDraft({ ...draft, record_audit: on }),
                }}
                value={draft.audit_retention_days}
                error={dayErrors.audit}
                onChange={(v) => setDraft({ ...draft, audit_retention_days: v })}
              />
              <RetentionTile
                what="System logs"
                detail="Kept in memory. Turn them on or off from the Logs page."
                effective={inForce("system_logs")}
                value={draft.system_log_retention_days}
                error={dayErrors.logs}
                onChange={(v) => setDraft({ ...draft, system_log_retention_days: v })}
              />
            </>
          ) : (
            <Tile>
              <p className="text-body text-muted">
                {settingsState === "error" ? "The saved days are unknown. Try again above to read them." : "Reading settings…"}
              </p>
            </Tile>
          )}
          <SaveBar
            status={
              storedChanged ? (
                <span className="text-[var(--color-warn-ink)]">
                  Another admin changed these while you were editing. Saving replaces theirs.
                </span>
              ) : settingsBlocked ?? (retentionInvalid ? "Fix the highlighted days to save." : retentionDirty ? "Unsaved changes" : retentionNote ?? "Everything is saved")
            }
          >
            {storedChanged ? <Button onClick={reloadSavedRetention}>Load theirs</Button> : null}
            <Button
              variant="primary"
              disabled={
                settingsState !== "ready" ||
                savingRetention ||
                !retentionDirty ||
                retentionInvalid
              }
              onClick={() => void saveRetention()}
            >
              {savingRetention ? "Saving…" : "Save history"}
            </Button>
          </SaveBar>
        </TileGrid>
      ) : null}
      {tab === "history" && retentionError ? (
        <ErrorNote error={retentionError} title="Could not save history settings" onRetry={() => void saveRetention()} className="mt-2.5" />
      ) : null}
      {tab === "history" && sweepError ? (
        <ErrorNote error={sweepError} title="Could not clean up" onRetry={() => void sweepNow()} className="mt-2.5" />
      ) : null}
    </>
  );
}

function Fact({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex items-center justify-between gap-4">
      <dt className="text-muted">{label}</dt>
      <dd className="min-w-0 truncate font-medium">{value}</dd>
    </div>
  );
}

function CleanupFacts({ status, nowSec }: { status: RetentionStatus; nowSec: number }) {
  const last = latestRun(status.runs);
  const failures = last ? errorText(last.errors) : [];
  const history = status.runs.slice(0, 5);
  return (
    <div className="grid min-w-0 gap-3">
      <div>
        <p className="text-lead font-semibold">
          {status.active ? "Running now" : dueLine(status.next_due_at, nowSec)}
        </p>
        <p className="mt-1 text-small text-muted">
          {status.active && last
            ? `Started ${relative(last.started_at, nowSec)}.`
            : `${lastRunLine(last, nowSec)}.`}
        </p>
      </div>
      {last && !status.active ? (
        <p className="text-small">
          <span className="font-semibold">{removedText(last.removed)}</span>
          <span className="text-muted"> in the last run.</span>
        </p>
      ) : null}
      {last && failures.length > 0 ? (
        <div
          role="alert"
          className="rounded-xl bg-[var(--color-warn-tint)] px-3.5 py-3 text-small text-[var(--color-warn-ink)]"
        >
          <p className="font-semibold">The last run could not finish every step.</p>
          <ul className="mt-1 grid gap-1">
            {failures.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </div>
      ) : null}
      {history.length > 1 ? (
        <ul className="grid gap-1.5 border-t border-line pt-3 text-small text-muted">
          {history.map((entry) => (
            <li
              key={`${entry.started_at}-${entry.trigger}`}
              className="flex flex-col gap-0.5 sm:flex-row sm:items-baseline sm:justify-between sm:gap-3"
            >
              <span className="whitespace-nowrap">
                {relative(entry.started_at, nowSec)} · {entry.trigger === "manual" ? "by hand" : "automatic"}
              </span>
              <span className="min-w-0 text-pretty sm:truncate sm:text-right">
                {removedText(entry.removed)} · {tookText(entry)}
              </span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

function RetentionTile({
  what,
  detail,
  toggle,
  value,
  error,
  effective,
  onChange,
}: {
  what: string;
  detail: string;
  toggle?: { on: boolean; label: string; onChange: (on: boolean) => void };
  value: string;
  error?: string;
  effective?: string;
  onChange: (value: string) => void;
}) {
  const detailId = useId();
  return (
    <Tile span="col-span-12 md:col-span-6 xl:col-span-3">
      <div className="flex min-h-6 items-center justify-between gap-3">
        <h2 className="text-body font-semibold">{what}</h2>
        {toggle ? (
          <Toggle checked={toggle.on} label={toggle.label} aria-describedby={detailId} onChange={toggle.onChange} />
        ) : null}
      </div>
      <p id={detailId} className="mt-1.5 text-small text-muted text-pretty">{detail}</p>
      {effective ? (
        <p className="mt-1 mb-4 text-small font-medium text-pretty">{effective}</p>
      ) : (
        <span className="mb-4 block h-0" aria-hidden="true" />
      )}
      <Field label="Days to keep" error={error} className="mt-auto">
        <Input
          type="number"
          size="lg"
          value={value}
          onChange={onChange}
          placeholder="Same as usage history"
          ariaLabel={`${what} retention in days`}
        />
      </Field>
    </Tile>
  );
}
