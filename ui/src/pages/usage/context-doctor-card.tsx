import { useId, useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  CaretDown,
  CaretRight,
  Eye,
  Info,
  Play,
  Stethoscope,
  WarningCircle,
} from "@phosphor-icons/react";
import { useToast } from "../../components/toast";
import {
  AlertBanner,
  Badge,
  Button,
  Card,
  CardHeader,
  CopyButton,
  ErrorNote,
  Modal,
  Select,
  Toggle,
  control,
  cx,
} from "../../components/ui";
import { api, type DoctorFinding, type DoctorState } from "../../lib/api";
import { compact, when } from "../../lib/format";
import {
  qk,
  useCombos,
  useDismissDoctorFinding,
  useDoctor,
  useDoctorPreview,
  useModels,
  useRunDoctor,
} from "../../lib/queries";
import { GATEWAY_SETTINGS_KEY, type Brand } from "../settings/gateway-settings";
import {
  DOCTOR_INTERVAL_OPTIONS,
  DOCTOR_PRIVACY_NOTE,
  doctorModeBadge,
  doctorRunErrorToast,
  doctorSeverityTone,
  doctorSourceBadge,
  formatDoctorStatusLine,
  formatFindingImpact,
  formatLastRunLabel,
  partitionDoctorFindings,
} from "./doctor-model";

type SavingControl = "enabled" | "model" | "interval";

function DoctorFindingRow({
  finding,
  dismissed,
  isAdmin,
  busy,
  onToggleDismiss,
}: {
  finding: DoctorFinding;
  dismissed: boolean;
  isAdmin: boolean;
  busy: boolean;
  onToggleDismiss: (fingerprint: string, nextDismissed: boolean) => void;
}) {
  const severity = doctorSeverityTone(finding.severity);
  const isWarn = severity === "warn";
  const Icon = isWarn ? WarningCircle : Info;
  const sourceBadge = doctorSourceBadge(finding.source);
  const impact = formatFindingImpact(finding);

  return (
    <li
      className={cx(
        "flex flex-wrap items-start justify-between gap-3 rounded-xl border px-3.5 py-3",
        dismissed
          ? "border-line bg-surface-2/60 opacity-75"
          : isWarn
            ? "border-[var(--color-warn-line)] bg-[var(--color-warn-tint)]"
            : "border-line bg-surface-2",
      )}
    >
      <div className="flex min-w-0 flex-1 items-start gap-2.5">
        <span
          aria-label={`Priority ${finding.priority}`}
          className="mt-0.5 inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full border border-line bg-surface px-1.5 font-mono text-[11px] font-semibold text-muted tnum"
        >
          #{finding.priority}
        </span>
        <span
          aria-hidden
          className={cx(
            "mt-0.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full",
            dismissed
              ? "text-faint"
              : isWarn
                ? "text-[var(--color-warn)]"
                : "text-[var(--color-info)]",
          )}
        >
          <Icon size={16} weight="fill" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-small font-medium text-fg">{finding.title}</p>
            <Badge tone={sourceBadge.tone}>{sourceBadge.label}</Badge>
          </div>
          {finding.explanation ? (
            <p className="mt-1 text-caption leading-relaxed text-muted">{finding.explanation}</p>
          ) : null}
          {finding.action ? (
            <p className="mt-1.5 text-caption leading-relaxed text-fg">
              <span className="font-medium text-muted">Action: </span>
              {finding.action}
            </p>
          ) : null}
          {impact ? (
            <p className="mt-1 font-mono text-caption text-faint tnum">{impact}</p>
          ) : null}
        </div>
      </div>

      {isAdmin ? (
        <div className="shrink-0 self-start">
          <Button
            variant="quiet"
            size="sm"
            disabled={busy}
            loading={busy}
            pendingLabel={dismissed ? "Restoring…" : "Dismissing…"}
            ariaLabel={dismissed ? `Undismiss ${finding.title}` : `Dismiss ${finding.title}`}
            onClick={() => onToggleDismiss(finding.fingerprint, !dismissed)}
          >
            {dismissed ? "Undismiss" : "Dismiss"}
          </Button>
        </div>
      ) : null}
    </li>
  );
}

export function ContextDoctorCard({ isAdmin = true }: { isAdmin?: boolean }) {
  const client = useQueryClient();
  const toast = useToast();
  const enabledId = useId();
  const modelId = useId();
  const modelListId = useId();
  const intervalId = useId();

  const query = useDoctor();
  const runDoctor = useRunDoctor();
  const preview = useDoctorPreview();
  const dismissFinding = useDismissDoctorFinding();
  const models = useModels(isAdmin);
  const combos = useCombos(isAdmin);

  const [saving, setSaving] = useState<SavingControl | null>(null);
  const [saveError, setSaveError] = useState<unknown>(null);
  const [previewOpen, setPreviewOpen] = useState(false);
  const [showDismissed, setShowDismissed] = useState(false);
  const [pendingFingerprint, setPendingFingerprint] = useState<string | null>(null);
  const [modelDraft, setModelDraft] = useState<string | null>(null);

  const modelSuggestions = useMemo(() => {
    const refs = new Set<string>();
    for (const model of models.data ?? []) refs.add(model.ref);
    for (const combo of combos.data ?? []) refs.add(`combo:${combo.name}`);
    return [...refs].sort((a, b) => a.localeCompare(b));
  }, [models.data, combos.data]);

  const data = query.data;
  const { active: activeFindings, dismissed: dismissedFindings } = useMemo(
    () => (data ? partitionDoctorFindings(data.findings) : { active: [], dismissed: [] }),
    [data],
  );

  const statusLine = data ? formatDoctorStatusLine(data) : undefined;
  const lastRunLabel = data ? formatLastRunLabel(data.last_run) : null;
  const lastRunTs = data?.last_run ? (data.last_run.finished_at ?? data.last_run.started_at) : null;
  const modeBadge = data ? doctorModeBadge(data.last_run) : null;
  const modelBadgeText = data?.model ?? data?.last_run?.model ?? null;
  const isRunning = Boolean(data?.running || runDoctor.isPending);

  const saveSettings = async (
    control: SavingControl,
    patch: { doctor?: { enabled?: boolean; interval_hours?: number }; capability_defaults?: { analysis: string | null } },
  ): Promise<boolean> => {
    setSaving(control);
    setSaveError(null);
    try {
      await api.put<Brand>("/api/settings", patch);
      client.setQueryData<DoctorState>(qk.doctor, (old) => {
        if (!old) return old;
        const nextEnabled = patch.doctor?.enabled ?? old.enabled;
        const nextInterval = patch.doctor?.interval_hours ?? old.interval_hours;
        const nextModel =
          patch.capability_defaults !== undefined ? patch.capability_defaults.analysis : old.model;
        return {
          ...old,
          enabled: nextEnabled,
          interval_hours: nextInterval,
          model: nextModel,
          next_run_at: !nextEnabled || nextInterval === 0 ? null : old.next_run_at,
        };
      });
      void client.invalidateQueries({ queryKey: qk.doctor });
      void client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
      if (patch.capability_defaults !== undefined) {
        void client.invalidateQueries({ queryKey: qk.capabilities });
      }
      return true;
    } catch (cause) {
      setSaveError(cause);
      return false;
    } finally {
      setSaving(null);
    }
  };

  const saveModel = async () => {
    const value = (modelDraft ?? data?.model ?? "").trim();
    if (!data || value === (data.model ?? "")) {
      setModelDraft(null);
      return;
    }
    const saved = await saveSettings("model", {
      capability_defaults: { analysis: value || null },
    });
    if (saved) setModelDraft(null);
  };

  const handleRunNow = () => {
    if (isRunning) return;
    runDoctor.mutate(undefined, {
      onSuccess: () => {
        toast.info("Context Doctor started", "Analyzing aggregated context efficiency…");
      },
      onError: (cause) => {
        const message = doctorRunErrorToast(cause);
        toast.error(message.title, message.detail);
      },
    });
  };

  const handleOpenPreview = () => {
    setPreviewOpen(true);
    preview.mutate();
  };

  const handleToggleDismiss = (fingerprint: string, nextDismissed: boolean) => {
    setPendingFingerprint(fingerprint);
    dismissFinding.mutate(
      { fingerprint, dismissed: nextDismissed },
      {
        onError: (cause) => {
          toast.error(
            nextDismissed ? "Could not dismiss finding" : "Could not restore finding",
            cause instanceof Error ? cause.message : String(cause),
          );
        },
        onSettled: () => {
          setPendingFingerprint((current) => (current === fingerprint ? null : current));
        },
      },
    );
  };

  const focusModelPicker = () => {
    const picker = document.getElementById(modelId);
    if (picker instanceof HTMLElement) {
      picker.scrollIntoView({ block: "nearest" });
      picker.focus();
    }
  };

  const previewJson = useMemo(
    () => (preview.data ? JSON.stringify(preview.data.input, null, 2) : ""),
    [preview.data],
  );

  return (
    <>
      <Card className="mb-4 min-w-0 overflow-hidden">
        <CardHeader
          icon={<Stethoscope size={16} />}
          title="Context Doctor"
          meta={
            data ? (
              <span className="inline-flex flex-wrap items-center gap-x-2 gap-y-0.5">
                <span>{statusLine}</span>
                {lastRunLabel ? (
                  <span title={lastRunTs ? when(lastRunTs) : undefined}>· {lastRunLabel}</span>
                ) : null}
              </span>
            ) : undefined
          }
          padding="compact"
          className="border-b border-line"
          action={
            data ? (
              <div className="flex flex-wrap items-center gap-1.5">
                {data.running ? <Badge tone="info">running</Badge> : null}
                {modelBadgeText ? (
                  <Badge tone="info" title={`Analysis model: ${modelBadgeText}`}>
                    {modelBadgeText}
                  </Badge>
                ) : null}
                {modeBadge ? (
                  <Badge tone={modeBadge.tone} title={modeBadge.tooltip}>
                    {modeBadge.label}
                  </Badge>
                ) : null}
              </div>
            ) : undefined
          }
        />

        <div className="flex flex-col gap-4 p-5">
          {query.isError ? (
            <ErrorNote
              title="Could not load Context Doctor"
              error={query.error}
              onRetry={() => void query.refetch()}
            />
          ) : query.isPending || !data ? (
            <p className="py-4 text-center text-small text-faint">Loading Context Doctor…</p>
          ) : (
            <>
              {isAdmin ? (
                <div className="flex flex-col gap-3 rounded-xl border border-line bg-surface-2 px-4 py-3.5">
                  <div className="grid grid-cols-1 gap-4 md:grid-cols-[auto_minmax(0,1fr)_auto] md:items-end">
                    <div className="flex items-center justify-between gap-3 md:flex-col md:items-start md:gap-1.5">
                      <label htmlFor={enabledId} className="text-caption font-medium text-muted">
                        Enabled
                      </label>
                      <div className="flex h-8 items-center">
                        <Toggle
                          id={enabledId}
                          checked={data.enabled}
                          disabled={saving !== null}
                          label="Enable Context Doctor"
                          onChange={(next) => void saveSettings("enabled", { doctor: { enabled: next } })}
                        />
                      </div>
                    </div>

                    <div className="flex min-w-0 flex-col gap-1.5">
                      <label htmlFor={modelId} className="text-caption font-medium text-muted">
                        Analysis model
                      </label>
                      <form
                        className="flex min-w-0 items-center gap-2"
                        onSubmit={(event) => {
                          event.preventDefault();
                          void saveModel();
                        }}
                      >
                        <input
                          id={modelId}
                          list={modelListId}
                          value={modelDraft ?? data.model ?? ""}
                          maxLength={200}
                          disabled={saving !== null}
                          onChange={(event) => setModelDraft(event.target.value)}
                          placeholder="provider/model or combo:name"
                          autoComplete="off"
                          spellCheck={false}
                          aria-label="Analysis model"
                          className={control + " min-w-0 flex-1 font-mono"}
                        />
                        <datalist id={modelListId}>
                          {modelSuggestions.map((ref) => (
                            <option key={ref} value={ref} />
                          ))}
                        </datalist>
                        <Button
                          type="submit"
                          variant="secondary"
                          size="sm"
                          disabled={
                            saving !== null ||
                            (modelDraft ?? data.model ?? "").trim() === (data.model ?? "")
                          }
                          loading={saving === "model"}
                        >
                          {modelDraft !== null && modelDraft.trim() === ""
                            ? "Clear"
                            : "Save"}
                        </Button>
                      </form>
                    </div>

                    <div className="flex flex-col gap-1.5 md:w-40">
                      <label htmlFor={intervalId} className="text-caption font-medium text-muted">
                        Run every
                      </label>
                      <Select
                        id={intervalId}
                        value={String(data.interval_hours)}
                        disabled={saving !== null}
                        ariaLabel="Run every"
                        onChange={(next) =>
                          void saveSettings("interval", {
                            doctor: { interval_hours: Number(next) },
                          })
                        }
                      >
                        {DOCTOR_INTERVAL_OPTIONS.map((option) => (
                          <option key={option.value} value={option.value}>
                            {option.label}
                          </option>
                        ))}
                      </Select>
                    </div>
                  </div>

                  {saveError ? (
                    <AlertBanner
                      tone="neg"
                      title="Could not save Context Doctor settings"
                      onDismiss={() => setSaveError(null)}
                    >
                      {saveError instanceof Error ? saveError.message : String(saveError)}
                    </AlertBanner>
                  ) : null}

                  <div className="flex flex-wrap items-center gap-2.5 border-t border-line pt-3">
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={isRunning}
                      loading={isRunning}
                      pendingLabel="Running…"
                      ariaLabel="Run Context Doctor now"
                      onClick={handleRunNow}
                    >
                      <Play size={12} weight="fill" aria-hidden />
                      Run now
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      ariaLabel="Preview what is sent to Context Doctor"
                      onClick={handleOpenPreview}
                    >
                      <Eye size={14} aria-hidden />
                      Preview what is sent
                    </Button>
                    <p className="text-caption text-faint">{DOCTOR_PRIVACY_NOTE}</p>
                  </div>
                </div>
              ) : null}

              {!data.model ? (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-line bg-surface-2/70 px-3.5 py-2.5 text-caption text-muted">
                  <span>
                    No analysis model is set — Context Doctor will run deterministic rules only
                    without calling a model.
                  </span>
                  {isAdmin ? (
                    <button
                      type="button"
                      onClick={focusModelPicker}
                      className="shrink-0 font-medium text-accent-text underline-offset-2 hover:underline focus-visible:underline"
                    >
                      Choose an analysis model
                    </button>
                  ) : null}
                </div>
              ) : null}

              {!data.last_run ? (
                <div className="flex flex-col items-start gap-2 rounded-xl border border-line bg-surface-2 px-4 py-4">
                  <p className="text-small font-medium text-fg">Context Doctor has not run yet</p>
                  <p className="max-w-[66ch] text-caption leading-relaxed text-muted">
                    Context Doctor analyzes your aggregated tool-group and client metrics to
                    highlight wasted context and rank the highest-impact fixes. It reuses exact
                    Phase 1 numbers. {DOCTOR_PRIVACY_NOTE}
                  </p>
                  {isAdmin ? (
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={isRunning}
                      loading={isRunning}
                      pendingLabel="Running…"
                      ariaLabel="Run Context Doctor now"
                      onClick={handleRunNow}
                    >
                      <Play size={12} weight="fill" aria-hidden />
                      Run now
                    </Button>
                  ) : (
                    <p className="text-caption text-faint">
                      An admin can run Context Doctor from this card.
                    </p>
                  )}
                </div>
              ) : (
                <>
                  {data.last_run.status === "failed" && data.last_run.error ? (
                    <AlertBanner tone="warn" title="Last run reported an error">
                      {data.last_run.error}
                    </AlertBanner>
                  ) : data.last_run.mode === "rules" && data.last_run.error ? (
                    <AlertBanner tone="info" title="Rule-based findings">
                      The analysis model was not used: {data.last_run.error}. Showing
                      rule-based findings.
                    </AlertBanner>
                  ) : null}

                  {data.last_run.summary ? (
                    <p className="max-w-[78ch] text-small leading-relaxed text-fg">
                      {data.last_run.summary}
                    </p>
                  ) : null}

                  <section aria-label="Context Doctor findings" className="border-t border-line pt-4">
                    <div className="mb-2.5 flex items-baseline justify-between gap-2">
                      <h3 className="text-caption font-semibold uppercase tracking-wide text-faint">
                        Prioritized findings
                      </h3>
                      <span className="text-caption text-faint tnum">
                        {activeFindings.length} active
                        {dismissedFindings.length > 0
                          ? ` · ${dismissedFindings.length} dismissed`
                          : ""}
                      </span>
                    </div>

                    {activeFindings.length > 0 ? (
                      <ol role="list" className="flex flex-col gap-2.5">
                        {activeFindings.map((finding) => (
                          <DoctorFindingRow
                            key={finding.fingerprint}
                            finding={finding}
                            dismissed={false}
                            isAdmin={isAdmin}
                            busy={pendingFingerprint === finding.fingerprint}
                            onToggleDismiss={handleToggleDismiss}
                          />
                        ))}
                      </ol>
                    ) : (
                      <p className="rounded-xl border border-line bg-surface-2 px-3.5 py-3 text-caption text-muted">
                        {dismissedFindings.length > 0
                          ? "All findings from the last run are dismissed."
                          : "No wasted-context findings from the last run."}
                      </p>
                    )}

                    {dismissedFindings.length > 0 ? (
                      <div className="mt-3">
                        <button
                          type="button"
                          aria-expanded={showDismissed}
                          onClick={() => setShowDismissed((prev) => !prev)}
                          className="inline-flex items-center gap-1.5 text-caption font-medium text-muted transition-colors hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                        >
                          {showDismissed ? (
                            <CaretDown size={12} aria-hidden />
                          ) : (
                            <CaretRight size={12} aria-hidden />
                          )}
                          <span>
                            {showDismissed
                              ? `Hide ${dismissedFindings.length} dismissed`
                              : `Show ${dismissedFindings.length} dismissed`}
                          </span>
                        </button>
                        {showDismissed ? (
                          <ol role="list" className="mt-2.5 flex flex-col gap-2">
                            {dismissedFindings.map((finding) => (
                              <DoctorFindingRow
                                key={finding.fingerprint}
                                finding={finding}
                                dismissed
                                isAdmin={isAdmin}
                                busy={pendingFingerprint === finding.fingerprint}
                                onToggleDismiss={handleToggleDismiss}
                              />
                            ))}
                          </ol>
                        ) : null}
                      </div>
                    ) : null}
                  </section>
                </>
              )}
            </>
          )}
        </div>
      </Card>

      <Modal
        open={previewOpen}
        onClose={() => setPreviewOpen(false)}
        variant="dialog"
        width="lg"
        title="What Context Doctor sends"
        description={DOCTOR_PRIVACY_NOTE}
        footer={
          <Button variant="secondary" size="sm" onClick={() => setPreviewOpen(false)}>
            Close
          </Button>
        }
      >
        {preview.isPending ? (
          <p className="py-8 text-center text-small text-faint">Building preview…</p>
        ) : preview.isError ? (
          <ErrorNote
            title="Could not load Context Doctor preview"
            error={preview.error}
            onRetry={() => preview.mutate()}
          />
        ) : preview.data ? (
          <div className="flex flex-col gap-4">
            <div className="flex flex-wrap items-center gap-2 text-caption text-muted">
              <Badge tone={preview.data.model ? "info" : "neutral"}>
                {preview.data.model ?? "Rules only (no model)"}
              </Badge>
              <span className="font-mono tnum">
                ~{compact(preview.data.estimated_input_tokens)} est. input tokens
              </span>
            </div>

            <div>
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <h3 className="text-caption font-semibold uppercase tracking-wide text-faint">
                  System prompt
                </h3>
                <CopyButton value={preview.data.system_prompt} label="Copy prompt" />
              </div>
              <pre className="max-h-48 overflow-auto whitespace-pre-wrap rounded-xl border border-line bg-surface-2 p-3 font-mono text-caption leading-relaxed text-fg">
                {preview.data.system_prompt}
              </pre>
            </div>

            <div>
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <h3 className="text-caption font-semibold uppercase tracking-wide text-faint">
                  Input JSON
                </h3>
                <CopyButton value={previewJson} label="Copy JSON" />
              </div>
              <pre className="max-h-72 overflow-auto rounded-xl border border-line bg-surface-2 p-3 font-mono text-caption leading-relaxed text-fg">
                {previewJson}
              </pre>
            </div>
          </div>
        ) : null}
      </Modal>
    </>
  );
}
