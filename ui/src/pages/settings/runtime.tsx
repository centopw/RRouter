import { useId, useState, type ComponentType } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import {
  ClockCounterClockwise,
  Cpu,
  Eye,
  Info,
  SquaresFour,
} from "@phosphor-icons/react";
import { api } from "../../lib/api";
import { useSystem } from "../../lib/queries";
import {
  AlertBanner,
  Button,
  ErrorNote,
  Field,
  Input,
  PageHeader,
  Toggle,
} from "../../components/ui";
import { UpdateCard } from "../../components/update-card";
import { uptime } from "../../lib/format";
import { cx } from "../../lib/cx";
import { GATEWAY_SETTINGS_KEY, useGatewaySettings, type Brand } from "./gateway-settings";

const MAX_RETENTION_DAYS = 3650;

type RuntimeTab = "system" | "capture" | "history";

const TABS: Array<{
  id: RuntimeTab;
  label: string;
  hint: string;
  icon: ComponentType<{ size?: number; weight?: "bold" | "regular" }>;
}> = [
  { id: "system", label: "System & Updates", hint: "process facts and software updates", icon: Cpu },
  { id: "capture", label: "Request Capture", hint: "privacy and body capture", icon: Eye },
  { id: "history", label: "History & Retention", hint: "stored history and purge", icon: ClockCounterClockwise },
];

function SectionTabs({
  tab,
  onChange,
}: {
  tab: RuntimeTab;
  onChange: (next: RuntimeTab) => void;
}) {
  return (
    <div
      role="tablist"
      aria-label="Runtime sections"
      className="flex min-w-0 max-w-full flex-wrap gap-1 overflow-x-auto pb-px"
    >
      {TABS.map((item) => {
        const active = item.id === tab;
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
              "inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-t-lg border-b-2 px-3 py-2 text-caption font-semibold transition-colors",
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

type SettingsState = "loading" | "error" | "ready";

type CaptureSettings = {
  capture_bodies?: boolean;
  capture_retention_days?: number | null;
  context_analytics?: boolean;
};

type HistorySettings = {
  record_attempts?: boolean;
  record_audit?: boolean;
  usage_retention_days?: number | null;
  attempts_retention_days?: number | null;
  audit_retention_days?: number | null;
  system_log_retention_days?: number | null;
};

type RetentionDraft = {
  record_attempts: boolean;
  record_audit: boolean;
  usage_retention_days: string;
  attempts_retention_days: string;
  audit_retention_days: string;
  system_log_retention_days: string;
};

function asText(value: number | null | undefined): string {
  return typeof value === "number" ? String(value) : "";
}

function draftFrom(stored: HistorySettings): RetentionDraft {
  return {
    record_attempts: stored.record_attempts ?? true,
    record_audit: stored.record_audit ?? true,
    usage_retention_days: asText(stored.usage_retention_days) || "0",
    attempts_retention_days: asText(stored.attempts_retention_days),
    audit_retention_days: asText(stored.audit_retention_days),
    system_log_retention_days: asText(stored.system_log_retention_days),
  };
}

function parseDays(value: string): number | null | "invalid" {
  const trimmed = value.trim();
  if (trimmed === "") return null;
  if (!/^\d+$/.test(trimmed)) return "invalid";
  const days = Number(trimmed);
  return days <= MAX_RETENTION_DAYS ? days : "invalid";
}

function dayError(value: string): string | undefined {
  return parseDays(value) === "invalid"
    ? `Use a whole number of days from 0 to ${MAX_RETENTION_DAYS}.`
    : undefined;
}

function describeDays(days: number | null): string {
  if (days === null) return "kept for the usage window";
  return days === 0 ? "kept until deleted by hand" : `kept ${days} days`;
}

function sameDays(left: string, right: string): boolean {
  const a = parseDays(left);
  const b = parseDays(right);
  if (a === "invalid" || b === "invalid") return left.trim() === right.trim();
  return a === b;
}

function draftDiffers(left: RetentionDraft, right: RetentionDraft): boolean {
  return (
    left.record_attempts !== right.record_attempts ||
    left.record_audit !== right.record_audit ||
    !sameDays(left.usage_retention_days, right.usage_retention_days) ||
    !sameDays(left.attempts_retention_days, right.attempts_retention_days) ||
    !sameDays(left.audit_retention_days, right.audit_retention_days) ||
    !sameDays(left.system_log_retention_days, right.system_log_retention_days)
  );
}

function patchFrom(draft: RetentionDraft): HistorySettings | null {
  const usage = parseDays(draft.usage_retention_days);
  const attempts = parseDays(draft.attempts_retention_days);
  const audit = parseDays(draft.audit_retention_days);
  const logs = parseDays(draft.system_log_retention_days);
  if (usage === "invalid" || attempts === "invalid" || audit === "invalid" || logs === "invalid") {
    return null;
  }
  return {
    record_attempts: draft.record_attempts,
    record_audit: draft.record_audit,
    usage_retention_days: usage,
    attempts_retention_days: attempts,
    audit_retention_days: audit,
    system_log_retention_days: logs,
  };
}

export default function RuntimeSettings() {
  const system = useSystem();
  const settings = useGatewaySettings();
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
  const captureStatus =
    settingsState === "ready"
      ? captureOn
        ? "on · writing bodies to the local database"
        : "off by default"
      : settingsState === "error"
        ? "unknown · settings did not load"
        : "loading…";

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
      ? "Save disabled — settings did not load."
      : settingsState === "loading"
        ? "Save disabled — settings are still loading."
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
    if (!draft) return;
    const patch = patchFrom(draft);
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
      const report = await api.post<Record<string, number>>("/api/settings/retention/sweep");
      const dropped = Object.entries(report)
        .filter(([, n]) => n > 0)
        .map(([name, n]) => `${name} ${n}`)
        .join(" · ");
      setSweepNote(dropped ? `removed ${dropped}` : "nothing was past its cutoff");
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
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
        subtitle="Process facts, request capture and stored history — each in its own place."
        tabs={<SectionTabs tab={tab} onChange={setTab} />}
      />

      {system.isError ? (
        <div className="mb-4">
          <ErrorNote error={system.error} onRetry={() => void system.refetch()} />
        </div>
      ) : null}

      {tab === "system" ? (
        <div className="grid min-w-0 grid-cols-1 gap-4">
          <section className="grid min-w-0 gap-4 lg:grid-cols-12">
            <div className="min-w-0 rounded-2xl border border-bgw-border bg-bgw-surface p-5 lg:col-span-7">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div>
                  <h2 className="text-body font-bold text-bgw-ink">Process facts</h2>
                  <p className="mt-0.5 text-caption text-bgw-muted">
                    Read-only: what this process is, and what it is serving.
                  </p>
                </div>
                <span className="rounded-full bg-bgw-subtle px-2 py-0.5 text-caption font-medium text-bgw-muted">
                  read-only
                </span>
              </div>
              <dl className="mt-3 grid gap-x-8 text-body md:grid-cols-2">
                <Row k="Version" v={`v${version}`} />
                <Row k="Uptime" v={system.data ? uptime(system.data.uptime_secs) : "—"} />
                <Row k="API keys required" v={system.data?.require_api_key ? "yes" : "no"} />
                <Row
                  k="Remote admin"
                  v={system.data?.allow_remote_admin ? "allowed" : "loopback only"}
                />
                <Row k="Master key" v={system.data?.master_key_source ?? "—"} />
                <Row
                  k="Static assets"
                  v={system.data?.static_assets ? "served from disk" : "embedded"}
                />
                <Row
                  k="Connections"
                  v={counts ? `${counts.active_connections} active of ${counts.connections}` : "—"}
                />
                <Row k="API keys" v={counts ? String(counts.api_keys) : "—"} />
                <Row k="Disabled models" v={counts ? String(counts.disabled_models) : "—"} />
                <Row k="Aliases / combos" v={counts ? `${counts.aliases} / ${counts.combos}` : "—"} />
              </dl>
              <p className="mt-3 border-t border-bgw-border pt-3 text-small leading-relaxed text-bgw-muted">
                Bind address, timeouts and other process settings are environment variables; see
                docs/DEPLOY.md. This page never shows credential material.
              </p>
            </div>

            <div className="flex min-w-0 flex-col justify-between gap-3 rounded-2xl border border-bgw-border bg-bgw-elevated p-5 lg:col-span-5">
              <div className="flex items-start gap-2">
                <Info size={16} weight="bold" className="mt-0.5 shrink-0 text-bgw-primary" />
                <div>
                  <h2 className="text-body font-bold text-bgw-ink">Model metadata moved</h2>
                  <p className="mt-1 text-caption leading-relaxed text-bgw-muted">
                    Sync and fetch now live with the registry they change, so routing edits stay
                    in one place.
                  </p>
                </div>
              </div>
              <Link
                to="/models"
                className="inline-flex w-fit items-center gap-1.5 rounded-lg bg-bgw-primary px-3 py-1.5 text-caption font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover"
              >
                <SquaresFour size={14} weight="bold" />
                Open Models
              </Link>
              <p className="text-caption leading-relaxed text-bgw-muted">
                Registry-only: metadata never adds or removes a model, so it cannot change
                routing.
              </p>
            </div>
          </section>

          <UpdateCard />
        </div>
      ) : null}

      {tab === "capture" ? (
        <div className="grid gap-4">
          {settingsState === "error" ? (
            <ErrorNote
              error={settings.error}
              title="Settings did not load"
              onRetry={() => void settings.refetch()}
            />
          ) : null}

          <section className="min-w-0 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="min-w-0">
                <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                  <Eye size={14} weight="bold" className="text-bgw-primary" />
                  Request capture
                </h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  Debug one request without keeping every conversation.
                </p>
              </div>
              <span
                className={cx(
                  "rounded-full px-2 py-0.5 text-caption font-medium",
                  captureOn ? "bg-bgw-amber-soft text-bgw-amber" : "bg-bgw-sage-soft text-bgw-sage",
                )}
              >
                {captureStatus}
              </span>
            </div>

            <div className="mt-4 flex min-w-0 flex-col gap-4">
              <AlertBanner tone="warn" title="This stores prompt and response content on this machine">
                Turning capture on writes each request body and the response the client received —
                including streamed SSE frames — into the gateway's local SQLite database. The values
                of <code className="font-mono text-caption">authorization</code>,{" "}
                <code className="font-mono text-caption">x-api-key</code>,{" "}
                <code className="font-mono text-caption">api-key</code> and{" "}
                <code className="font-mono text-caption">cookie</code> are redacted before writing,
                but the conversation itself is kept in cleartext. Bodies are capped at 64 KiB each
                and pruned on the captured-body retention below.
              </AlertBanner>

              <div className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-bgw-border bg-bgw-elevated px-4 py-3">
                <p id={captureHintId} className="max-w-[62ch] text-small leading-relaxed text-bgw-muted">
                  Needed only to debug a specific request in the inspector, for example to see the
                  exact prompt a provider received. Leave it off otherwise.
                </p>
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
              </div>

              <div className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-bgw-border bg-bgw-elevated px-4 py-3">
                <div className="max-w-[62ch]">
                  <p className="text-small font-semibold text-bgw-ink">Context analytics</p>
                  <p id={contextAnalyticsHintId} className="mt-0.5 text-small leading-relaxed text-bgw-muted">
                    Stores names, counts and sizes of tools and prompt sections per request, never
                    text, and powers Usage → Context efficiency.
                  </p>
                </div>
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
              </div>

              <div className="flex flex-wrap items-end gap-4 border-t border-bgw-border pt-4">
                <Field
                  className="w-[190px] max-w-full shrink-0"
                  label="Keep captured bodies (days)"
                  hint="Blank follows the usage window; 0 keeps bodies until deleted by hand."
                  error={captureDaysError}
                >
                  <Input
                    type="number"
                    size="sm"
                    mono
                    value={captureRetention}
                    onChange={setCaptureRetention}
                    placeholder={settingsState === "ready" ? "follow usage" : "unknown"}
                    ariaLabel="captured bodies retention in days"
                    disabled={savingCaptureDays || settingsState !== "ready"}
                  />
                </Field>
                <p className="mb-1 min-w-[200px] max-w-[52ch] flex-1 text-caption leading-snug text-bgw-muted">
                  Applies to captured bodies only, and only while capture is on: turning capture
                  off writes nothing new, and bodies already stored age out on this setting.
                </p>
              </div>

              {captureError ? (
                <ErrorNote error={captureError} title="Could not save capture settings" />
              ) : null}

              {captureStoredChanged ? (
                <div className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-xl border border-bgw-border bg-bgw-amber-soft/50 px-3 py-2">
                  <p role="status" className="text-caption leading-snug text-[var(--color-warn-ink)]">
                    Another admin changed the saved capture retention after this form loaded.
                    Saving replaces that value with what is shown here.
                  </p>
                  <Button size="sm" variant="quiet" onClick={reloadSavedCaptureDays}>
                    reload saved values
                  </Button>
                </div>
              ) : null}

              <div className="flex flex-wrap items-center gap-3 border-t border-bgw-border pt-3">
                <Button
                  variant="primary"
                  disabled={
                    settingsState !== "ready" ||
                    savingCaptureDays ||
                    !captureDaysDirty ||
                    captureDaysError !== undefined
                  }
                  onClick={() => void saveCaptureDays()}
                >
                  {savingCaptureDays ? "saving…" : "save captured-body retention"}
                </Button>
                {settingsBlocked ? (
                  <span className="text-small text-bgw-muted">{settingsBlocked}</span>
                ) : captureDaysError ? (
                  <span className="text-small text-bgw-muted">Fix the highlighted value to save.</span>
                ) : captureDaysDirty ? (
                  <span className="text-small text-bgw-muted">Unsaved changes</span>
                ) : null}
                {captureNote ? (
                  <p role="status" aria-live="polite" className="text-small text-[var(--color-pos)]">
                    {captureNote}
                  </p>
                ) : null}
              </div>
            </div>
          </section>
        </div>
      ) : null}

      {tab === "history" ? (
        <div className="grid gap-4">
          {settingsState === "error" ? (
            <ErrorNote
              error={settings.error}
              title="Settings did not load"
              onRetry={() => void settings.refetch()}
            />
          ) : null}

          <section className="min-w-0 rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="min-w-0">
                <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                  <ClockCounterClockwise size={14} weight="bold" className="text-bgw-primary" />
                  Stored history
                </h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  One lifetime per store; swept daily.
                </p>
              </div>
              <span className="rounded-full bg-bgw-subtle px-2 py-0.5 text-caption font-medium text-bgw-muted">
                swept daily · 0 keeps until deleted
              </span>
            </div>

            <p className="mt-3 max-w-[70ch] text-small leading-relaxed text-bgw-muted">
              A blank box follows the usage window. The switches and days below are a draft:
              nothing changes until you choose save retention, and turning a switch off stops new
              rows being written without touching rows already stored.
            </p>

            <div className="mt-4 flex min-w-0 flex-col gap-4">
              {settingsState === "ready" && draft && dayErrors ? (
                <div className="min-w-0 max-w-full overflow-x-auto">
                  <table className="w-full border-collapse text-body">
                    <thead>
                      <tr className="border-b border-bgw-border text-caption text-bgw-muted">
                        <th className="py-2 pr-4 text-left font-medium">store</th>
                        <th className="py-2 pr-4 text-left font-medium">record</th>
                        <th className="w-[140px] py-2 text-left font-medium">Keep (days)</th>
                      </tr>
                    </thead>
                    <tbody>
                      <RetentionRow
                        what="Usage, cost and quota history"
                        detail="The accounting ledger: budgets, quotas and the Activity page read it, so it cannot be switched off."
                        value={draft.usage_retention_days}
                        error={dayErrors.usage}
                        onChange={(v) => setDraft({ ...draft, usage_retention_days: v })}
                      />
                      <RetentionRow
                        what="Attempt traces"
                        detail="One row per dispatch attempt: provider, model, status and latency. Backs the request inspector."
                        toggle={{
                          on: draft.record_attempts,
                          label: "record attempts",
                          onChange: (on) => setDraft({ ...draft, record_attempts: on }),
                        }}
                        value={draft.attempts_retention_days}
                        error={dayErrors.attempts}
                        onChange={(v) => setDraft({ ...draft, attempts_retention_days: v })}
                      />
                      <RetentionRow
                        what="Audit trail"
                        detail="Admin and identity events, and the webhook fan-out they feed."
                        toggle={{
                          on: draft.record_audit,
                          label: "record audit events",
                          onChange: (on) => setDraft({ ...draft, record_audit: on }),
                        }}
                        value={draft.audit_retention_days}
                        error={dayErrors.audit}
                        onChange={(v) => setDraft({ ...draft, audit_retention_days: v })}
                      />
                      <RetentionRow
                        what="System logs"
                        detail="The in-memory console buffer behind the System logs page; its switch lives there."
                        value={draft.system_log_retention_days}
                        error={dayErrors.logs}
                        onChange={(v) => setDraft({ ...draft, system_log_retention_days: v })}
                      />
                    </tbody>
                  </table>
                </div>
              ) : (
                <p className="text-small leading-relaxed text-bgw-muted">
                  {settingsState === "error"
                    ? "Retention values are unknown: the settings request failed, and this page never shows a guessed value instead. Retry the request above to read them."
                    : "Reading retention settings…"}
                </p>
              )}

              {storedChanged ? (
                <div className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-xl border border-bgw-border bg-bgw-amber-soft/50 px-3 py-2">
                  <p role="status" className="text-caption leading-snug text-[var(--color-warn-ink)]">
                    Another admin changed the saved retention after this form loaded. Saving
                    replaces those values with what is shown here.
                  </p>
                  <Button size="sm" variant="quiet" onClick={reloadSavedRetention}>
                    reload saved values
                  </Button>
                </div>
              ) : null}

              <div className="flex flex-wrap items-center gap-3 border-t border-bgw-border pt-3">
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
                  {savingRetention ? "saving…" : "save retention"}
                </Button>
                <Button variant="quiet" disabled={sweepBusy} onClick={() => void sweepNow()}>
                  {sweepBusy ? "sweeping…" : "run sweep now"}
                </Button>
                {settingsBlocked ? (
                  <span className="text-small text-bgw-muted">{settingsBlocked}</span>
                ) : retentionInvalid ? (
                  <span className="text-small text-bgw-muted">
                    Fix the highlighted day values to save.
                  </span>
                ) : retentionDirty ? (
                  <span className="text-small text-bgw-muted">Unsaved changes</span>
                ) : null}
                {sweepNote ? (
                  <span role="status" aria-live="polite" className="text-small text-bgw-muted">
                    {sweepNote}
                  </span>
                ) : null}
              </div>

              {retentionError ? (
                <ErrorNote
                  error={retentionError}
                  title="Could not save retention"
                  onRetry={() => void saveRetention()}
                />
              ) : null}
              {sweepError ? (
                <ErrorNote
                  error={sweepError}
                  title="Could not run the sweep"
                  onRetry={() => void sweepNow()}
                />
              ) : null}
              {retentionNote ? (
                <p role="status" aria-live="polite" className="text-small text-[var(--color-pos)]">
                  {retentionNote}
                </p>
              ) : null}
              <p className="text-caption leading-relaxed text-bgw-muted">
                Days must be a whole number from 0 to {MAX_RETENTION_DAYS}; anything else is refused
                before the save, and the box keeps what you typed so you can fix it. The next
                scheduled sweep applies a change within a day, and “run sweep now” applies it
                immediately.
              </p>
            </div>
          </section>
        </div>
      ) : null}
    </>
  );
}

function Row({ k, v }: { k: string; v: string }) {
  return (
    <div className="flex items-center justify-between gap-4 border-b border-bgw-border py-2.5 last:border-0">
      <dt className="text-bgw-muted">{k}</dt>
      <dd className="min-w-0 truncate text-right font-mono text-small text-bgw-ink tnum">{v}</dd>
    </div>
  );
}

function RetentionRow({
  what,
  detail,
  toggle,
  value,
  error,
  onChange,
}: {
  what: string;
  detail: string;
  toggle?: { on: boolean; label: string; onChange: (on: boolean) => void };
  value: string;
  error?: string;
  onChange: (value: string) => void;
}) {
  const id = useId();
  const errorId = `${id}-error`;
  const detailId = `${id}-detail`;
  return (
    <tr className="border-b border-bgw-border align-top last:border-0">
      <td className="py-3 pr-4">
        <div className="text-small font-semibold text-bgw-ink">{what}</div>
        <p id={detailId} className="mt-0.5 max-w-[52ch] text-caption leading-snug text-bgw-muted">
          {detail}
        </p>
      </td>
      <td className="py-3 pr-4">
        {toggle ? (
          <Toggle
            checked={toggle.on}
            label={toggle.label}
            aria-describedby={detailId}
            onChange={toggle.onChange}
          />
        ) : (
          <span className="text-caption text-bgw-muted">always on</span>
        )}
      </td>
      <td className="w-[140px] py-2.5">
        <label htmlFor={id} className="sr-only">
          keep (days)
        </label>
        <Input
          id={id}
          type="number"
          size="sm"
          mono
          value={value}
          onChange={onChange}
          placeholder="follow usage"
          ariaLabel={`${what} retention in days`}
          invalid={Boolean(error)}
          aria-describedby={error ? errorId : undefined}
        />
        {error ? (
          <span id={errorId} role="alert" className="mt-1 block text-caption text-[var(--color-neg-ink)]">
            {error}
          </span>
        ) : null}
      </td>
    </tr>
  );
}
