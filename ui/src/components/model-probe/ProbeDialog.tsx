import { useState } from "react";
import {
  Badge,
  Button,
  Checkbox,
  ErrorNote,
  Field,
  Input,
  Modal,
  Text,
  cx,
} from "../ui";
import { ms, when } from "../../lib/format";
import type { ProbeField, ProbeKind, ProbeResult, ProbeRun } from "../../lib/api";
import { useApplyProbe, useModels, useProbeRun, useStartProbes } from "../../lib/queries";
import {
  DEFAULT_CEILING,
  DEFAULT_KINDS,
  FIELD_LABELS,
  KIND_LABEL,
  MAX_CEILING,
  PROBE_KINDS,
  STATUS_TONE,
  costNote,
  detectedChanges,
  formatFact,
  modelFacts,
  type ProbeFacts,
} from "./helpers";

export type ProbeTarget = { id: string; label: string };

export function ProbeDialog({ models, onClose }: { models: ProbeTarget[]; onClose: () => void }) {
  const [selected, setSelected] = useState<string[]>(() => models.map((model) => model.id));
  const [kinds, setKinds] = useState<ProbeKind[]>(DEFAULT_KINDS);
  const [ceilingText, setCeilingText] = useState(String(DEFAULT_CEILING));
  const [started, setStarted] = useState<ProbeRun[] | null>(null);
  const start = useStartProbes();
  const registry = useModels();

  const ceiling = Number(ceilingText);
  const ceilingProblem =
    ceilingText.trim() === ""
      ? "set a ceiling"
      : !Number.isFinite(ceiling) || ceiling < 8_192 || ceiling > MAX_CEILING
        ? `between 8,192 and ${MAX_CEILING.toLocaleString()}`
        : null;
  const canRun = selected.length > 0 && kinds.length > 0 && ceilingProblem === null && !start.isPending;

  const labelOf = new Map(models.map((model) => [model.id, model.label] as const));
  const factsOf = (model: string): ProbeFacts => {
    const found = (registry.data ?? []).find((row) => row.ref === model || row.id === model);
    return found ? modelFacts(found) : {};
  };

  const toggleModel = (id: string) =>
    setSelected((current) =>
      current.includes(id) ? current.filter((value) => value !== id) : [...current, id],
    );
  const toggleKind = (kind: ProbeKind) =>
    setKinds((current) =>
      current.includes(kind) ? current.filter((value) => value !== kind) : [...current, kind],
    );

  const run = () => {
    start.mutate(
      { models: selected, kinds, ceiling },
      { onSuccess: (body) => setStarted(body.runs) },
    );
  };

  return (
    <Modal
      open
      title={started ? "Probing models" : "Run probes"}
      description={
        started
          ? "Each model's run reports as its probes finish. Apply rewrites only the fields you tick."
          : "Measures real capacity and capabilities over the gateway's own /v1 path."
      }
      width="lg"
      onClose={onClose}
      footer={
        started ? (
          <Button variant="secondary" onClick={onClose}>
            Close
          </Button>
        ) : (
          <>
            <Button variant="quiet" onClick={onClose}>
              Cancel
            </Button>
            <Button variant="primary" disabled={!canRun} loading={start.isPending} onClick={run}>
              Run probes
            </Button>
          </>
        )
      }
    >
      {started ? (
        <div className="flex flex-col gap-4">
          {start.error ? <ErrorNote error={start.error} title="Could not start probes" /> : null}
          {started.map((seed) => (
            <RunCard
              key={seed.id}
              seed={seed}
              label={labelOf.get(seed.model) ?? seed.model}
              current={factsOf(seed.model)}
            />
          ))}
        </div>
      ) : (
        <div className="flex flex-col gap-5">
          <section className="flex min-w-0 flex-col gap-1.5">
            <div className="flex items-baseline justify-between gap-3">
              <span className="text-small font-semibold text-ink-soft">Models</span>
              <span className="text-caption text-faint tnum" aria-live="polite">
                {selected.length} of {models.length} selected
              </span>
            </div>
            {models.length === 0 ? (
              <Text variant="small" tone="muted">
                No models to probe.
              </Text>
            ) : (
              <div className="max-h-[220px] overflow-auto rounded-[var(--radius-card)] border border-line bg-surface-2">
                <label className="flex cursor-pointer items-center gap-2 border-b border-line px-2.5 py-1.5 text-small">
                  <Checkbox
                    checked={selected.length === models.length}
                    indeterminate={selected.length > 0 && selected.length < models.length}
                    onChange={(next) => setSelected(next ? models.map((model) => model.id) : [])}
                    ariaLabel="Select every model"
                  />
                  <span className="text-caption text-faint">
                    {selected.length === models.length ? "clear all" : "select all"}
                  </span>
                </label>
                <div className="py-1">
                  {models.map((model) => (
                    <label
                      key={model.id}
                      className="flex min-w-0 items-center gap-2 px-2.5 py-1 text-small hover:bg-[var(--color-row-hover)]"
                      title={model.id}
                    >
                      <Checkbox
                        checked={selected.includes(model.id)}
                        onChange={() => toggleModel(model.id)}
                        ariaLabel={model.label}
                      />
                      <span className="truncate text-muted">{model.label}</span>
                    </label>
                  ))}
                </div>
              </div>
            )}
          </section>

          <section className="flex min-w-0 flex-col gap-1.5">
            <div className="flex items-baseline justify-between gap-3">
              <span className="text-small font-semibold text-ink-soft">Probes</span>
              <span className="text-caption text-faint">{kinds.length} selected</span>
            </div>
            <div className="grid gap-x-4 gap-y-1.5 sm:grid-cols-2">
              {PROBE_KINDS.map((meta) => (
                <label
                  key={meta.kind}
                  className="flex min-w-0 items-start gap-2 py-0.5 text-small"
                  title={meta.hint}
                >
                  <Checkbox
                    checked={kinds.includes(meta.kind)}
                    onChange={() => toggleKind(meta.kind)}
                    ariaLabel={meta.label}
                    className="mt-0.5"
                  />
                  <span className="min-w-0">
                    <span className={cx("block truncate", meta.expensive ? "text-muted" : "text-fg")}>
                      {meta.label}
                      {meta.expensive ? <span className="text-faint"> · context-heavy</span> : null}
                    </span>
                    <span className="block truncate text-caption text-faint">{meta.hint}</span>
                  </span>
                </label>
              ))}
            </div>
          </section>

          <Field
            label="Context ceiling"
            hint="Highest prompt size the context probe may attempt. The hard maximum is 1,048,576 tokens."
            error={ceilingProblem ? `must be a whole number ${ceilingProblem}` : undefined}
            aside={
              <span className="tnum">
                {costNote(kinds, Number.isFinite(ceiling) ? ceiling : DEFAULT_CEILING)}
              </span>
            }
          >
            <Input
              type="number"
              value={ceilingText}
              onChange={setCeilingText}
              placeholder={String(DEFAULT_CEILING)}
              invalid={ceilingProblem !== null}
            />
          </Field>
        </div>
      )}
    </Modal>
  );
}

function RunCard({ seed, label, current }: { seed: ProbeRun; label: string; current: ProbeFacts }) {
  const live = useProbeRun(seed.id);
  const run = live.data ?? seed;
  const [picked, setPicked] = useState<ProbeField[] | null>(null);
  const apply = useApplyProbe();

  const changes = detectedChanges(run.detected, current);
  const fields = picked ?? changes.filter((change) => change.changed).map((change) => change.field);
  const toggleField = (field: ProbeField, next: boolean) =>
    setPicked(next ? [...fields, field] : fields.filter((value) => value !== field));

  return (
    <section className="min-w-0 rounded-[var(--radius-card)] border border-line bg-surface-2">
      <header className="flex min-w-0 flex-wrap items-center gap-2 border-b border-line px-3 py-2">
        <span className="min-w-0 flex-1 truncate text-small font-medium text-fg" title={seed.model}>
          {label}
        </span>
        <Badge
          tone={run.status === "failed" ? "neg" : run.status === "running" ? "info" : "pos"}
          title={`started ${when(run.created_at)}`}
        >
          {run.status === "running" ? "running…" : run.status === "failed" ? "failed" : "done"}
        </Badge>
      </header>

      <div className="flex flex-col divide-y divide-line">
        {run.kinds.map((kind) => {
          const result = run.results.find((entry) => entry.kind === kind);
          return <ResultRow key={kind} kind={kind} result={result} />;
        })}
      </div>

      {run.error ? (
        <div className="px-3 pb-3">
          <ErrorNote error={run.error} title="Run failed" />
        </div>
      ) : null}

      {run.status === "done" ? (
        <div className="flex flex-col gap-2 border-t border-line px-3 py-3">
          {changes.length === 0 ? (
            <Text variant="caption" tone="faint">
              This run detected no values to write back.
            </Text>
          ) : (
            <>
              <span className="text-small font-semibold text-ink-soft">Apply detected values</span>
              {changes.map((change) => (
                <label
                  key={change.field}
                  className="flex min-w-0 items-center gap-2 text-small"
                  title={`stored: ${formatFact(change.field, change.current)}`}
                >
                  <Checkbox
                    checked={fields.includes(change.field)}
                    onChange={(next) => toggleField(change.field, next)}
                    ariaLabel={FIELD_LABELS[change.field]}
                  />
                  <span className="min-w-0 flex-1 truncate text-muted">{FIELD_LABELS[change.field]}</span>
                  <span className="whitespace-nowrap text-caption text-faint tnum">
                    {formatFact(change.field, change.current)} → {formatFact(change.field, change.detected)}
                  </span>
                  {change.changed ? <Badge tone="accent">changed</Badge> : <Badge>same</Badge>}
                </label>
              ))}
              <div className="flex items-center gap-2 pt-1">
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={fields.length === 0 || apply.isSuccess}
                  loading={apply.isPending}
                  onClick={() => apply.mutate({ id: run.id, fields })}
                >
                  Apply {fields.length} value{fields.length === 1 ? "" : "s"}
                </Button>
                {apply.isSuccess ? <Badge tone="pos">applied</Badge> : null}
              </div>
              {apply.error ? <ErrorNote error={apply.error} title="Could not apply" /> : null}
            </>
          )}
        </div>
      ) : null}
    </section>
  );
}

function ResultRow({ kind, result }: { kind: ProbeKind; result: ProbeResult | undefined }) {
  return (
    <div className="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-baseline gap-x-3 gap-y-0.5 px-3 py-1.5 text-small">
      <span className="truncate text-fg">{KIND_LABEL[kind]}</span>
      <span className="flex items-baseline justify-end gap-2">
        {result ? (
          <>
            <span className="whitespace-nowrap text-caption text-faint tnum">{ms(result.latency_ms)}</span>
            <Badge tone={STATUS_TONE[result.status]} title={result.detail}>
              {result.status}
            </Badge>
          </>
        ) : (
          <Badge>queued</Badge>
        )}
      </span>
      {result?.detail ? (
        <span className="col-span-2 truncate text-caption text-faint" title={result.detail}>
          {result.detail}
        </span>
      ) : null}
    </div>
  );
}
