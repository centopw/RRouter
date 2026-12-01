import { useId, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { api, type FetchResult, type SyncResult } from "../../lib/api";
import { qk, useConnections, useSystem } from "../../lib/queries";
import {
  AlertBanner,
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
import { UpdateCard } from "../../components/update-card";
import { uptime } from "../../lib/format";
import { GATEWAY_SETTINGS_KEY, useGatewaySettings, type Brand } from "./gateway-settings";

/** The ceiling the gateway stores; a larger day count is refused, never clamped. */
const MAX_RETENTION_DAYS = 3650;

/** What the gateway reports about itself, plus limited registry and runtime maintenance. */
export default function RuntimeSettings() {
  const system = useSystem();
  const settings = useGatewaySettings();
  const connections = useConnections();
  const client = useQueryClient();

  const [connectionId, setConnectionId] = useState("");
  const [metadataBusy, setMetadataBusy] = useState<null | "sync" | "fetch">(null);
  const [metadataNote, setMetadataNote] = useState<string | null>(null);
  const [savingCapture, setSavingCapture] = useState(false);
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
  const [error, setError] = useState<unknown>(null);
  /** The capture card's help text is the switch's description, not a detached paragraph. */
  const captureHintId = useId();

  const counts = system.data?.counts;
  const version = system.data?.version ?? "—";

  const syncMetadata = async () => {
    setMetadataBusy("sync");
    setMetadataNote(null);
    setError(null);
    try {
      const result = await api.post<SyncResult>("/api/models/sync");
      setMetadataNote(`synced ${result.models} models from ${result.providers} providers`);
      await client.invalidateQueries({ queryKey: qk.models });
    } catch (e) {
      setError(e);
    } finally {
      setMetadataBusy(null);
    }
  };

  const fetchMetadata = async () => {
    const target = connectionId || connections.data?.[0]?.id;
    if (!target) return;
    setMetadataBusy("fetch");
    setMetadataNote(null);
    setError(null);
    try {
      const result = await api.post<FetchResult>("/api/models/fetch", { connection_id: target });
      setMetadataNote(`${result.added} new of ${result.count} listed by ${result.provider}`);
      await client.invalidateQueries({ queryKey: qk.models });
    } catch (e) {
      setError(e);
    } finally {
      setMetadataBusy(null);
    }
  };

  // The settings query is typed for the white-label fields; capture and history ride in the
  // same flat blob, so read them through a narrow view instead of widening the shared type.
  const blob = settings.data as (Brand & CaptureSettings & HistorySettings) | undefined;
  /** Loaded, failed and still-loading are three states: a failure never reads as "off"/"0". */
  const settingsState: SettingsState =
    blob !== undefined ? "ready" : settings.isError ? "error" : "loading";
  const captureOn = blob?.capture_bodies === true;
  const captureStatus =
    settingsState === "ready"
      ? captureOn
        ? "on · writing bodies to the local database"
        : "off by default"
      : settingsState === "error"
        ? "unknown · settings did not load"
        : "loading…";

  /**
   * The stored values this draft was last seeded from (or saved as). Comparing the draft
   * against this snapshot — not the live blob — keeps a background refetch from inventing
   * an "Unsaved changes" state the operator never typed.
   */
  const [baseline, setBaseline] = useState<RetentionDraft | null>(null);
  /**
   * The capture-day box's own seed: the value it was last seeded from (or saved as), so a
   * refetch that moves `capture_retention_days` cannot invent an "Unsaved changes" state.
   */
  const [captureBaseline, setCaptureBaseline] = useState<string | null>(null);

  const storedDraft = blob ? draftFrom(blob) : null;
  const storedCaptureDays = blob ? asText(blob.capture_retention_days) : null;
  /** Dirty against the seed, not the live blob — a sweep or another admin is not an edit. */
  const captureDaysDirty =
    captureBaseline !== null && !sameDays(captureRetention, captureBaseline);

  if (blob && storedDraft && baseline === null) {
    // First blob: seed the boxes once. Capture days are seeded by their own block below.
    setBaseline(storedDraft);
    setDraft(storedDraft);
  } else if (
    storedDraft &&
    draft !== null &&
    baseline !== null &&
    !draftDiffers(draft, baseline) &&
    draftDiffers(storedDraft, baseline)
  ) {
    // No unsaved edits and the gateway's values moved (another admin, another tab, a
    // sweep's refetch): follow the stored values silently rather than flag a phantom edit.
    setBaseline(storedDraft);
    setDraft(storedDraft);
  }

  if (storedCaptureDays !== null) {
    if (captureBaseline === null) {
      // First read: seed the box and its baseline together.
      setCaptureBaseline(storedCaptureDays);
      setCaptureRetention(storedCaptureDays);
    } else if (!captureDaysDirty && !sameDays(storedCaptureDays, captureBaseline)) {
      // The operator changed nothing and the stored day count moved: re-seed silently,
      // so saving this card can never put the older displayed value back.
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
  // Another writer moved the saved retention while this card holds unsaved edits: saving
  // would put our older values back over theirs, so say so before it can happen.
  const storedChanged =
    retentionDirty &&
    baseline !== null &&
    storedDraft !== null &&
    draftDiffers(storedDraft, baseline);
  // Same guard for the capture-day box: a stored value that moved under an unsaved edit.
  const captureStoredChanged =
    captureDaysDirty &&
    captureBaseline !== null &&
    storedCaptureDays !== null &&
    !sameDays(storedCaptureDays, captureBaseline);

  /** Drop the unsaved draft and take the values the gateway holds right now. */
  const reloadSavedRetention = () => {
    if (!storedDraft) return;
    setDraft(storedDraft);
    setBaseline(storedDraft);
    setRetentionError(null);
    setRetentionNote(null);
  };

  /** Drop the unsaved day count and take the value the gateway holds right now. */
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

  /** Partial write: the toggle owns `capture_bodies` alone, so a stale copy of any other
   *  key can never be written back over a value another tab just saved. */
  const toggleCapture = async (next: boolean) => {
    // Keep an edit that is already in progress; otherwise track the stored day count that
    // comes back with the toggle, so the box never claims an unsaved change nobody made.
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
        // The box now shows the stored count, so the baseline moves with it.
        setCaptureBaseline(days);
      }
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (e) {
      setCaptureError(e);
    } finally {
      setSavingCapture(false);
    }
  };

  /** Partial write: the capture card owns `capture_retention_days` alone. */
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
      // The baseline moves with our own save, so it can never look like someone else's edit.
      setCaptureBaseline(storedDays);
      setCaptureNote(`Saved — captured bodies are ${describeDays(days)}.`);
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (e) {
      setCaptureError(e);
    } finally {
      setSavingCaptureDays(false);
    }
  };

  /** Partial write: this card owns its own retention keys, so it never sends — and can
   *  never clobber — the captured-body retention the capture card writes. */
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
      // Re-seed from the response: the box shows what the gateway stored, not what was typed.
      // The baseline moves with it, so our own save can never look like someone else's.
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
        subtitle="Read-only facts about this process, plus registry and runtime maintenance."
      />

      {system.isError ? (
        <div className="mb-4">
          <ErrorNote error={system.error} onRetry={() => void system.refetch()} />
        </div>
      ) : null}
      {error ? (
        <div className="mb-4">
          <ErrorNote error={error} title="Action failed" />
        </div>
      ) : null}

      <Card>
        <CardHeader title="Facts" action={<span className="text-caption text-faint">read-only</span>} />
        <dl className="grid gap-x-8 gap-y-0 px-5 pb-4 text-body md:grid-cols-2">
          <Row k="Version" v={`v${version}`} />
          <Row k="Uptime" v={system.data ? uptime(system.data.uptime_secs) : "—"} />
          <Row k="API keys required" v={system.data?.require_api_key ? "yes" : "no"} />
          <Row k="Remote admin" v={system.data?.allow_remote_admin ? "allowed" : "loopback only"} />
          <Row k="Master key" v={system.data?.master_key_source ?? "—"} />
          <Row k="Static assets" v={system.data?.static_assets ? "served from disk" : "embedded"} />
          <Row
            k="Connections"
            v={counts ? `${counts.active_connections} active of ${counts.connections}` : "—"}
          />
          <Row k="API keys" v={counts ? String(counts.api_keys) : "—"} />
          <Row k="Disabled models" v={counts ? String(counts.disabled_models) : "—"} />
          <Row k="Aliases / combos" v={counts ? `${counts.aliases} / ${counts.combos}` : "—"} />
        </dl>
        <p className="border-t border-line px-5 py-3 text-small text-faint">
          Bind address, timeouts and other process settings are environment variables; see
          docs/DEPLOY.md. This page never shows credential material.
        </p>
      </Card>

      <Card className="mt-4">
        <CardHeader title="Model metadata" action={<span className="text-caption text-faint">registry-only · never changes routing</span>} />
        <div className="flex flex-col gap-4 px-5 pb-5">
          <div className="grid gap-4 min-[800px]:grid-cols-2">
            <div>
              <p className="text-small leading-relaxed text-muted">
                <span className="font-medium text-fg">sync metadata</span> downloads models.dev and
                updates context windows, prices and capabilities for models this gateway already
                lists. It never adds or removes a model, so it cannot change routing.
              </p>
              <Button className="mt-3" disabled={metadataBusy !== null} onClick={() => void syncMetadata()}>
                {metadataBusy === "sync" ? "syncing…" : "sync metadata"}
              </Button>
            </div>
            <div>
              <p className="text-small leading-relaxed text-muted">
                <span className="font-medium text-fg">fetch</span> asks one connected account for
                the model list the provider itself serves, and stores those ids as upstream rows.
                Use it after adding a provider or when a new model is missing.
              </p>
              <div className="mt-3 flex items-center gap-2">
                <div className="min-w-0 flex-1">
                  <Select
                    ariaLabel="fetch connection"
                    value={connectionId || (connections.data?.[0]?.id ?? "")}
                    onChange={setConnectionId}
                    disabled={(connections.data ?? []).length === 0}
                  >
                    {(connections.data ?? []).length === 0 ? (
                      <option value="">no connections</option>
                    ) : (
                      (connections.data ?? []).map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.provider} · {c.email ?? c.name ?? c.id.slice(0, 8)}
                        </option>
                      ))
                    )}
                  </Select>
                </div>
                <Button
                  disabled={metadataBusy !== null || (connections.data ?? []).length === 0}
                  onClick={() => void fetchMetadata()}
                >
                  {metadataBusy === "fetch" ? "fetching…" : "fetch"}
                </Button>
              </div>
            </div>
          </div>
          {metadataNote ? (
            <p role="status" aria-live="polite" className="text-small text-[var(--color-pos)]">
              {metadataNote}
            </p>
          ) : null}
        </div>
      </Card>

      {settingsState === "error" ? (
        <div className="mb-4 mt-4">
          <ErrorNote
            error={settings.error}
            title="Settings did not load"
            onRetry={() => void settings.refetch()}
          />
        </div>
      ) : null}

      <Card className={settingsState === "error" ? "" : "mt-4"}>
        <CardHeader
          title="Request capture"
          action={<span className="text-caption text-faint">{captureStatus}</span>}
        />
        <div className="flex flex-col gap-4 px-5 pb-5">
          <AlertBanner tone="warn" title="This stores prompt and response content on this machine">
            Turning capture on writes each request body and the response the client received —
            including streamed SSE frames — into the gateway's local SQLite database. The values of{" "}
            <code className="font-mono text-caption">authorization</code>,{" "}
            <code className="font-mono text-caption">x-api-key</code>,{" "}
            <code className="font-mono text-caption">api-key</code> and{" "}
            <code className="font-mono text-caption">cookie</code> are redacted before writing, but
            the conversation itself is kept in cleartext. Bodies are capped at 64 KiB each and
            pruned on the captured-body retention below.
          </AlertBanner>
          <div className="flex flex-wrap items-center justify-between gap-4">
            <p
              id={captureHintId}
              className="max-w-[62ch] text-small leading-relaxed text-muted"
            >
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
          <div className="flex flex-wrap items-end gap-4 border-t border-line pt-4">
            <Field
              className="w-[190px] shrink-0"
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
            <p className="mb-1 min-w-[200px] max-w-[52ch] flex-1 text-caption leading-snug text-faint">
              Applies to captured bodies only, and only while capture is on: turning capture
              off writes nothing new, and bodies already stored age out on this setting.
            </p>
          </div>
          {captureError ? (
            <ErrorNote error={captureError} title="Could not save capture settings" />
          ) : null}
        </div>
        <div className="flex flex-wrap items-center gap-3 border-t border-line px-5 py-3">
          {captureStoredChanged ? (
            <div className="flex w-full flex-wrap items-center gap-x-3 gap-y-1">
              <p role="status" className="text-caption leading-snug text-[var(--color-warn-ink)]">
                Another admin changed the saved capture retention after this form loaded. Saving
                replaces that value with what is shown here.
              </p>
              <Button size="sm" variant="quiet" onClick={reloadSavedCaptureDays}>
                reload saved values
              </Button>
            </div>
          ) : null}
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
            <span className="text-small text-faint">{settingsBlocked}</span>
          ) : captureDaysError ? (
            <span className="text-small text-faint">Fix the highlighted value to save.</span>
          ) : captureDaysDirty ? (
            <span className="text-small text-faint">Unsaved changes</span>
          ) : null}
          {captureNote ? (
            <p role="status" aria-live="polite" className="text-small text-[var(--color-pos)]">
              {captureNote}
            </p>
          ) : null}
        </div>
      </Card>

      <Card className="mt-4">
        <CardHeader
          title="Stored history"
          action={
            <span className="text-caption text-faint">
              swept daily · 0 keeps until deleted by hand
            </span>
          }
        />
        <div className="flex flex-col gap-4 px-5 pb-5">
          <p className="max-w-[70ch] text-small leading-relaxed text-muted">
            Every store listed here has its own lifetime. A blank box follows the usage
            window. The switches and days below are a draft: nothing changes until you choose
            save retention, and turning a switch off stops new rows being written without
            touching rows already stored.
          </p>
          {settingsState === "ready" && draft && dayErrors ? (
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-body">
                <thead>
                  <tr className="border-b border-line text-caption text-faint">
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
            <p className="text-small leading-relaxed text-muted">
              {settingsState === "error"
                ? "Retention values are unknown: the settings request failed, and this page never shows a guessed value instead. Retry the request above to read them."
                : "Reading retention settings…"}
            </p>
          )}
          {storedChanged ? (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-line pt-3">
              <p role="status" className="text-caption leading-snug text-[var(--color-warn-ink)]">
                Another admin changed the saved retention after this form loaded. Saving replaces
                those values with what is shown here.
              </p>
              <Button size="sm" variant="quiet" onClick={reloadSavedRetention}>
                reload saved values
              </Button>
            </div>
          ) : null}
          <div className="flex flex-wrap items-center gap-3">
            <Button
              variant="primary"
              disabled={
                settingsState !== "ready" || savingRetention || !retentionDirty || retentionInvalid
              }
              onClick={() => void saveRetention()}
            >
              {savingRetention ? "saving…" : "save retention"}
            </Button>
            <Button variant="quiet" disabled={sweepBusy} onClick={() => void sweepNow()}>
              {sweepBusy ? "sweeping…" : "run sweep now"}
            </Button>
            {settingsBlocked ? (
              <span className="text-small text-faint">{settingsBlocked}</span>
            ) : retentionInvalid ? (
              <span className="text-small text-faint">Fix the highlighted day values to save.</span>
            ) : retentionDirty ? (
              <span className="text-small text-faint">Unsaved changes</span>
            ) : null}
            {sweepNote ? (
              <span role="status" aria-live="polite" className="text-small text-muted">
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
          <p className="text-caption text-faint">
            Days must be a whole number from 0 to {MAX_RETENTION_DAYS}; anything else is refused
            before the save, and the box keeps what you typed so you can fix it. The next
            scheduled sweep applies a change within a day, and “run sweep now” applies it
            immediately.
          </p>
        </div>
      </Card>

      <div className="mt-4">
        <UpdateCard />
      </div>
    </>
  );
}

function Row({ k, v }: { k: string; v: string }) {
  return (
    <div className="flex items-center justify-between gap-4 border-b border-[var(--color-rule)] py-2.5 last:border-0">
      <dt className="text-faint">{k}</dt>
      <dd className="min-w-0 truncate text-right font-mono text-small text-muted tnum">{v}</dd>
    </div>
  );
}

/** A settings read is loaded, failed or still pending — never a value to guess from. */
type SettingsState = "loading" | "error" | "ready";

/** The capture half of the settings blob; the white-label type stays untouched. */
type CaptureSettings = {
  capture_bodies?: boolean;
  capture_retention_days?: number | null;
};

/** The retention half of the settings blob; the white-label type stays untouched. */
type HistorySettings = {
  record_attempts?: boolean;
  record_audit?: boolean;
  usage_retention_days?: number | null;
  attempts_retention_days?: number | null;
  audit_retention_days?: number | null;
  system_log_retention_days?: number | null;
};

/** Text drafts, because an empty box means "follow the usage window", not zero. */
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

/** `null` is a blank box (follow the usage window); `"invalid"` must be refused, not coerced. */
function parseDays(value: string): number | null | "invalid" {
  const trimmed = value.trim();
  if (trimmed === "") return null;
  // Digits only, so "-1", "1.5" and "4e3" reach the operator as errors instead of a store.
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

/** Two boxes hold the same setting when they parse to the same day count. */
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

/** Stored history's own keys only; `null` when a day box cannot be sent as typed. */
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
  /** Why the box cannot be saved; rendered under the input and wired via `aria-describedby`. */
  error?: string;
  onChange: (value: string) => void;
}) {
  const id = useId();
  const errorId = `${id}-error`;
  const detailId = `${id}-detail`;
  return (
    <tr className="border-b border-[var(--color-rule)] align-top last:border-0">
      <td className="py-3 pr-4">
        <div className="font-medium text-fg">{what}</div>
        <p id={detailId} className="mt-0.5 max-w-[52ch] text-caption leading-snug text-faint">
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
          <span className="text-caption text-faint">always on</span>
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
          <span
            id={errorId}
            role="alert"
            className="mt-1 block text-caption text-[var(--color-neg-ink)]"
          >
            {error}
          </span>
        ) : null}
      </td>
    </tr>
  );
}
