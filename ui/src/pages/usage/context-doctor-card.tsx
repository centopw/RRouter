import { useId, useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useToast } from "../../components/toast";
import {
  Badge,
  Button,
  CopyButton,
  ErrorNote,
  Field,
  Input,
  Modal,
  Select,
  Toggle,
} from "../../components/ui";
import { api, type DoctorFinding, type DoctorState } from "../../lib/api";
import { SettingRow } from "../../components/molecules/SettingRow";
import { Tile, TileGrid } from "../../components/molecules/Tile";
import { FindingList, type FindingItem } from "./finding-list";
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
  doctorRunErrorToast,
  doctorSeverityTone,
  formatDoctorStatusLine,
  formatFindingImpact,
  formatLastRunLabel,
  partitionDoctorFindings,
} from "./doctor-model";

type SavingControl = "enabled" | "model" | "interval";

function findingItem(finding: DoctorFinding): FindingItem {
  const impact = formatFindingImpact(finding);
  return {
    id: finding.fingerprint,
    title: finding.title,
    warn: doctorSeverityTone(finding.severity) === "warn",
    fingerprint: finding.fingerprint,
    body: (
      <>
        {finding.explanation ? <p>{finding.explanation}</p> : null}
        {finding.action ? <p className="mt-1.5 text-fg">{finding.action}</p> : null}
        <p className="mt-1.5 tnum">{[impact, finding.source === "llm" ? "Written by the analysis model" : null].filter(Boolean).join(". ")}</p>
      </>
    ),
  };
}

export function ContextDoctorCard({ isAdmin = true }: { isAdmin?: boolean }) {
  const client = useQueryClient();
  const toast = useToast();
  const modelListId = useId();

  const query = useDoctor();
  const runDoctor = useRunDoctor();
  const preview = useDoctorPreview();
  const dismissFinding = useDismissDoctorFinding();
  const models = useModels(isAdmin);
  const combos = useCombos(isAdmin);

  const [saving, setSaving] = useState<SavingControl | null>(null);
  const [saveError, setSaveError] = useState<unknown>(null);
  const [previewOpen, setPreviewOpen] = useState(false);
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

  const previewJson = useMemo(
    () => (preview.data ? JSON.stringify(preview.data.input, null, 2) : ""),
    [preview.data],
  );

  return (
    <>
      <h2 className="mb-2.5 mt-7 px-1 text-heading font-semibold">Context Doctor</h2>
      {query.isError ? (
        <ErrorNote
          title="Could not load Context Doctor"
          error={query.error}
          onRetry={() => void query.refetch()}
        />
      ) : query.isPending || !data ? (
        <Tile><p role="status" className="text-body text-muted">Loading Context Doctor…</p></Tile>
      ) : (
        <TileGrid>
          <Tile
            title="Advice"
            aside={lastRunLabel ? <span title={lastRunTs ? when(lastRunTs) : undefined}>{lastRunLabel}</span> : undefined}
            span={isAdmin ? "col-span-12 min-[1180px]:col-span-8" : "col-span-12"}
          >
            {!data.last_run ? (
              <p className="max-w-[66ch] text-body text-muted text-pretty">
                Context Doctor reads your tool and client totals and lists the changes that save the most tokens. It
                has not run yet.{isAdmin ? "" : " Ask an administrator to run it."}
              </p>
            ) : (
              <>
                {data.last_run.error ? (
                  <p role="status" className="mb-4 rounded-xl bg-warn-tint px-4 py-3 text-small text-warn-ink">
                    {data.last_run.status === "failed"
                      ? `The last run failed: ${data.last_run.error}`
                      : `The analysis model was not used, so this advice comes from fixed rules: ${data.last_run.error}`}
                  </p>
                ) : null}
                {data.last_run.summary ? (
                  <p className="mb-5 max-w-[72ch] text-body text-pretty">{data.last_run.summary}</p>
                ) : null}
                <FindingList
                  active={activeFindings.map(findingItem)}
                  dismissed={dismissedFindings.map(findingItem)}
                  empty="The last run found nothing to improve."
                  pendingFingerprint={pendingFingerprint}
                  canDismiss={isAdmin}
                  onToggleDismiss={handleToggleDismiss}
                />
              </>
            )}
          </Tile>

          {isAdmin ? (
            <Tile title="How it runs" span="col-span-12 min-[1180px]:col-span-4 min-[1180px]:self-start">
              <div className="grid grid-cols-1 gap-5">
                <SettingRow label="Run on a schedule" detail={statusLine}>
                  <Toggle
                    checked={data.enabled}
                    disabled={saving !== null}
                    label="Enable Context Doctor"
                    onChange={(next) => void saveSettings("enabled", { doctor: { enabled: next } })}
                  />
                </SettingRow>
                <Field label="Every">
                  <Select
                    className="h-11"
                    value={String(data.interval_hours)}
                    disabled={saving !== null}
                    ariaLabel="Run every"
                    onChange={(next) => void saveSettings("interval", { doctor: { interval_hours: Number(next) } })}
                  >
                    {DOCTOR_INTERVAL_OPTIONS.map((option) => (
                      <option key={option.value} value={option.value}>
                        {option.label}
                      </option>
                    ))}
                  </Select>
                </Field>
                <form
                  onSubmit={(event) => {
                    event.preventDefault();
                    void saveModel();
                  }}
                >
                  <Field label="Analysis model" hint={data.model ? undefined : "Without one, advice comes from fixed rules."}>
                    <Input
                      size="lg"
                      mono
                      list={modelListId}
                      value={modelDraft ?? data.model ?? ""}
                      disabled={saving !== null}
                      onChange={(next) => setModelDraft(next.slice(0, 200))}
                      placeholder="provider/model or combo:name"
                      autoComplete="off"
                      ariaLabel="Analysis model"
                    />
                  </Field>
                  <datalist id={modelListId}>
                    {modelSuggestions.map((ref) => (
                      <option key={ref} value={ref} />
                    ))}
                  </datalist>
                  {modelDraft !== null && modelDraft.trim() !== (data.model ?? "") ? (
                    <Button type="submit" variant="secondary" className="mt-3" loading={saving === "model"}>
                      {modelDraft.trim() === "" ? "Clear model" : "Save model"}
                    </Button>
                  ) : null}
                </form>
                {saveError ? <ErrorNote title="Could not save Context Doctor settings" error={saveError} /> : null}
                <div className="flex flex-wrap gap-2">
                  <Button variant="primary" loading={isRunning} pendingLabel="Running…" ariaLabel="Run Context Doctor now" onClick={handleRunNow}>
                    Run now
                  </Button>
                  <Button variant="secondary" ariaLabel="Preview what is sent to Context Doctor" onClick={handleOpenPreview}>
                    See what is sent
                  </Button>
                </div>
                <p className="text-small text-muted text-pretty">{DOCTOR_PRIVACY_NOTE}</p>
              </div>
            </Tile>
          ) : null}
        </TileGrid>
      )}

      <Modal
        open={previewOpen}
        onClose={() => setPreviewOpen(false)}
        variant="dialog"
        width="lg"
        title="What Context Doctor sends"
        description={DOCTOR_PRIVACY_NOTE}
        footer={
          <Button variant="secondary" onClick={() => setPreviewOpen(false)}>
            Close
          </Button>
        }
      >
        {preview.isPending ? (
          <p className="py-8 text-center text-small text-muted">Building preview…</p>
        ) : preview.isError ? (
          <ErrorNote
            title="Could not load Context Doctor preview"
            error={preview.error}
            onRetry={() => preview.mutate()}
          />
        ) : preview.data ? (
          <div className="flex flex-col gap-4">
            <div className="flex flex-wrap items-center gap-2 text-small text-muted">
              <Badge tone={preview.data.model ? "info" : "neutral"}>
                {preview.data.model ?? "Rules only (no model)"}
              </Badge>
              <span className="font-mono tnum">
                ~{compact(preview.data.estimated_input_tokens)} est. input tokens
              </span>
            </div>

            <div>
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <h3 className="text-small font-semibold">
                  System prompt
                </h3>
                <CopyButton value={preview.data.system_prompt} label="Copy prompt" />
              </div>
              <pre className="max-h-48 overflow-auto whitespace-pre-wrap rounded-xl bg-surface-2 p-3.5 font-mono text-small text-fg">
                {preview.data.system_prompt}
              </pre>
            </div>

            <div>
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <h3 className="text-small font-semibold">
                  Data
                </h3>
                <CopyButton value={previewJson} label="Copy JSON" />
              </div>
              <pre className="max-h-72 overflow-auto rounded-xl bg-surface-2 p-3.5 font-mono text-small text-fg">
                {previewJson}
              </pre>
            </div>
          </div>
        ) : null}
      </Modal>
    </>
  );
}
