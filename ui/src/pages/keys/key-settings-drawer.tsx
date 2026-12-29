import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  ArrowsClockwiseIcon,
  ArrowSquareOutIcon,
  PencilSimpleIcon,
  TrashIcon,
} from "@phosphor-icons/react";
import {
  Button,
  ConfirmDialog,
  CopyChip,
  ErrorNote,
  Field,
  Input,
  Modal,
  Segmented,
  Select,
  control,
  cx,
} from "../../components/ui";
import { Checkbox, SectionLabel } from "../../components/atoms";
import { ModelPicker } from "../../components/model-picker";
import { compact, parseUsd, usd, usdInput, when } from "../../lib/format";
import {
  qk,
  useKeyModels,
  useModels,
  usePlaygroundKey,
  useTeams,
  useUpdateKey,
  useUpdateKeyModels,
} from "../../lib/queries";
import {
  ApiError,
  api,
  type BudgetWindow,
  type Guardrails,
  type KeyModelMap,
  type KeyResult,
  type KeyScope,
  type NewKey,
  type UpdateKey,
} from "../../lib/api";
import { SpendProgressBar, WINDOW_NOW, createdDay, statusOf } from "./spend-cell";

export const MAX_KEY_NAME = 100;
export const MAX_BLOCKED_TERMS = 200;
export const MAX_TERM_CHARS = 200;

export const SCOPES: ReadonlyArray<{ id: KeyScope; label: string }> = [
  { id: "inference", label: "Inference" },
  { id: "admin", label: "Admin" },
];

export function toCount(value: string): number {
  const n = Math.floor(Number(value));
  return Number.isFinite(n) && n > 0 ? n : 0;
}

export function toDateInput(ts: number | null): string {
  if (ts === null) return "";
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export function fromDateInput(value: string): number | null {
  if (value === "") return null;
  const [y, m, d] = value.split("-").map(Number);
  if (y === undefined || m === undefined || d === undefined) return null;
  const at = new Date(y, m - 1, d, 23, 59, 59, 0);
  return Number.isNaN(at.getTime()) ? null : Math.floor(at.getTime() / 1000);
}

export function intLimitProblem(value: string): string | null {
  const text = value.trim();
  if (text === "") return null;
  if (!/^\d+$/.test(text)) return "Enter a whole number, or leave empty for unlimited.";
  const parsed = Number(text);
  if (!Number.isSafeInteger(parsed) || parsed < 0) {
    return "Enter a non-negative whole number.";
  }
  return null;
}

export function errorCode(error: unknown): string | null {
  if (!(error instanceof ApiError)) return null;
  const body: unknown = error.body;
  if (typeof body !== "object" || body === null || !("error" in body)) return null;
  const inner = body.error;
  if (typeof inner !== "object" || inner === null || !("code" in inner)) return null;
  return typeof inner.code === "string" ? inner.code : null;
}

export function mapKey(pairs: KeyModelMap[]): string {
  return JSON.stringify(pairs.map((p) => [p.from.trim(), p.to]));
}

export function validateMap(
  pairs: KeyModelMap[],
  refs: Set<string> | null,
  original: Map<string, string>,
): string | null {
  const seen = new Set<string>();
  for (const [i, pair] of pairs.entries()) {
    const from = pair.from.trim();
    if (from === "") return `mapping ${i + 1}: enter the model name a client sends`;
    if (seen.has(from)) return `mapping ${i + 1}: "${from}" is already mapped`;
    seen.add(from);
    if (pair.to === "") return `mapping ${i + 1}: choose a model this gateway serves`;
    if (refs !== null && !refs.has(pair.to) && original.get(from) !== pair.to) {
      return `mapping ${i + 1}: "${pair.to}" is not in the model list`;
    }
  }
  return null;
}

export function buildGuardrailsPolicy(input: {
  maxPrompt: string;
  blocked: string[];
  scanOutput: boolean;
  redact: boolean;
}): { guardrails: Guardrails | null } | { problem: string } {
  const capText = input.maxPrompt.trim();
  const cap = capText === "" ? undefined : Number(capText);
  if (cap !== undefined && (!Number.isInteger(cap) || cap < 0)) {
    return { problem: "max prompt characters: whole number, or empty for unlimited" };
  }
  const guardrails: Guardrails | null =
    cap === undefined && input.blocked.length === 0 && !input.scanOutput && !input.redact
      ? null
      : {
          ...(cap === undefined ? {} : { max_prompt_chars: cap }),
          blocked: input.blocked,
          scan_output: input.scanOutput,
          redact_pii: input.redact,
        };
  return { guardrails };
}

export function InlineError({ error }: { error: unknown }) {
  const message = error instanceof Error ? error.message : String(error);
  const code = errorCode(error);
  return (
    <div
      role="alert"
      className="rounded-xl border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-3 py-2 text-small"
    >
      <span className="break-words text-neg">{message}</span>
      {code ? <span className="ml-2 font-mono text-caption text-faint">{code}</span> : null}
    </div>
  );
}

function DateInput({
  value,
  onChange,
  ariaLabel,
  disabled,
}: {
  value: string;
  onChange: (v: string) => void;
  ariaLabel: string;
  disabled?: boolean;
}) {
  return (
    <input
      type="date"
      value={value}
      disabled={disabled}
      aria-label={ariaLabel}
      onChange={(e) => onChange(e.target.value)}
      className={cx(control, "tnum")}
    />
  );
}

function StatusBadge({ active, expired }: { active: boolean; expired: boolean }) {
  if (active && !expired) {
    return (
      <span className="inline-flex items-center gap-1.5 rounded-full bg-bgw-sage-soft px-2 py-0.5 font-mono text-caption text-bgw-sage">
        <span className="h-1.5 w-1.5 rounded-full bg-bgw-sage" />
        active
      </span>
    );
  }
  if (active && expired) {
    return (
      <span className="inline-flex items-center gap-1.5 rounded-full bg-bgw-amber-soft px-2 py-0.5 font-mono text-caption text-bgw-amber">
        <span className="h-1.5 w-1.5 rounded-full bg-bgw-amber" />
        expired
      </span>
    );
  }
  return (
    <span className="inline-flex items-center gap-1.5 rounded-full bg-bgw-subtle px-2 py-0.5 font-mono text-caption text-bgw-muted">
      <span className="h-1.5 w-1.5 rounded-full bg-bgw-strong" />
      disabled
    </span>
  );
}

export function PlaygroundKeyModal({ onClose }: { onClose: () => void }) {
  const key = usePlaygroundKey();
  return (
    <Modal
      title="Playground key"
      variant="dialog"
      width="sm"
      open
      onClose={onClose}
      description="Issued and kept by the gateway. It is accepted on /v1 only from this dashboard's playground, with an admin session."
      footer={
        <Button variant="primary" onClick={onClose}>
          Done
        </Button>
      }
    >
      <div className="flex flex-col gap-3">
        {key.isError ? (
          <ErrorNote error={key.error} onRetry={() => void key.refetch()} />
        ) : key.data ? (
          <CopyChip value={key.data.key} label="playground key" className="w-full" />
        ) : (
          <p className="text-small text-faint">minting the key…</p>
        )}
        <p className="text-small text-muted">
          Deleting the row removes this key; the playground mints a new one on its next visit.
          Limits, models and guardrails stay editable here like any other key.
        </p>
      </div>
    </Modal>
  );
}

export function KeySettingsDrawer({ row, onClose }: { row: KeyResult; onClose: () => void }) {
  const client = useQueryClient();
  const [formProblem, setFormProblem] = useState<string | null>(null);
  const [name, setName] = useState(row.name ?? "");
  const [active, setActive] = useState(row.is_active);
  const [scope, setScope] = useState<KeyScope>(row.scope);
  const [team, setTeam] = useState(row.team_id ?? "");
  const teams = useTeams();
  const [rpm, setRpm] = useState(row.rpm > 0 ? String(row.rpm) : "");
  const [tpm, setTpm] = useState(row.tpm > 0 ? String(row.tpm) : "");
  const [budget, setBudget] = useState(row.budget_tokens > 0 ? String(row.budget_tokens) : "");
  const [budgetUsd, setBudgetUsd] = useState(usdInput(row.budget_micros));
  const [limitsProblem, setLimitsProblem] = useState<{
    rpm: string | null;
    tpm: string | null;
    budget: string | null;
  }>({ rpm: null, tpm: null, budget: null });
  const [budgetProblem, setBudgetProblem] = useState<string | null>(null);
  const [expires, setExpires] = useState(toDateInput(row.expires_at));
  const [allowed, setAllowed] = useState<string[]>(row.allowed_models ?? []);
  const [resets, setResets] = useState<BudgetWindow>(row.budget_window);
  const [maxPrompt, setMaxPrompt] = useState(
    row.guardrails?.max_prompt_chars !== undefined ? String(row.guardrails.max_prompt_chars) : "",
  );
  const [blocked, setBlocked] = useState<string[]>(row.guardrails?.blocked ?? []);
  const [scanOutput, setScanOutput] = useState(row.guardrails?.scan_output ?? false);
  const [redact, setRedact] = useState(row.guardrails?.redact_pii ?? false);
  const [term, setTerm] = useState("");
  const [guardProblem, setGuardProblem] = useState<string | null>(null);
  const [revoking, setRevoking] = useState(false);
  const [rotating, setRotating] = useState(false);
  const [rotateConfirm, setRotateConfirm] = useState(false);
  const [rotated, setRotated] = useState<NewKey | null>(null);
  const [rotateError, setRotateError] = useState<unknown>(null);

  const limitsRef = useRef<HTMLElement>(null);

  const map = useKeyModels(row.id);
  const [pairs, setPairs] = useState<KeyModelMap[]>([]);
  const [baseline, setBaseline] = useState<KeyModelMap[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const nameInvalid = [...name.trim()].length > MAX_KEY_NAME;

  const catalog = useModels();
  const refs = useMemo(
    () => (catalog.isSuccess ? new Set((catalog.data ?? []).map((m) => m.ref)) : null),
    [catalog.isSuccess, catalog.data],
  );
  const targets = useMemo(() => [...(refs ?? [])].sort(), [refs]);
  const listId = `key-mappings-${row.id}`;

  useEffect(() => {
    if (baseline !== null || map.data === undefined) return;
    setPairs(map.data);
    setBaseline(map.data);
  }, [baseline, map.data]);

  const first = useRef<HTMLButtonElement>(null);
  const scopeHintId = useId();
  useEffect(() => {
    const frame = window.requestAnimationFrame(() => first.current?.focus());
    return () => window.cancelAnimationFrame(frame);
  }, []);

  const patchKey = useUpdateKey();
  const putMap = useUpdateKeyModels(row.id);

  const remove = useMutation({
    mutationFn: (id: string) => api.del<{ deleted: boolean }>(`/api/keys/${id}`),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: qk.keys });
      void client.invalidateQueries({ queryKey: qk.system });
    },
  });

  const isDirty = useMemo(() => {
    const initialMaxPrompt =
      row.guardrails?.max_prompt_chars !== undefined ? String(row.guardrails.max_prompt_chars) : "";
    return (
      name.trim() !== (row.name ?? "").trim() ||
      active !== row.is_active ||
      (row.kind !== "playground" && scope !== row.scope) ||
      team !== (row.team_id ?? "") ||
      expires !== toDateInput(row.expires_at) ||
      toCount(rpm) !== row.rpm ||
      toCount(tpm) !== row.tpm ||
      toCount(budget) !== row.budget_tokens ||
      budgetUsd.trim() !== usdInput(row.budget_micros) ||
      resets !== row.budget_window ||
      JSON.stringify(allowed) !== JSON.stringify(row.allowed_models ?? []) ||
      (baseline !== null && mapKey(pairs) !== mapKey(baseline)) ||
      maxPrompt.trim() !== initialMaxPrompt ||
      JSON.stringify(blocked) !== JSON.stringify(row.guardrails?.blocked ?? []) ||
      scanOutput !== (row.guardrails?.scan_output ?? false) ||
      redact !== (row.guardrails?.redact_pii ?? false)
    );
  }, [
    row,
    name,
    active,
    scope,
    team,
    expires,
    rpm,
    tpm,
    budget,
    budgetUsd,
    resets,
    allowed,
    baseline,
    pairs,
    maxPrompt,
    blocked,
    scanOutput,
    redact,
  ]);

  const setPair = (index: number, next: Partial<KeyModelMap>) => {
    setPairs(pairs.map((pair, i) => (i === index ? { ...pair, ...next } : pair)));
  };

  const addTerm = () => {
    const next = term.trim().toLowerCase();
    if (next === "") return;
    if (blocked.length >= MAX_BLOCKED_TERMS) {
      setGuardProblem(`a key carries at most ${MAX_BLOCKED_TERMS} blocked phrases`);
      return;
    }
    if ([...next].length > MAX_TERM_CHARS) {
      setGuardProblem(`a blocked phrase is limited to ${MAX_TERM_CHARS} characters`);
      return;
    }
    if (blocked.includes(next)) {
      setTerm("");
      setGuardProblem(null);
      return;
    }
    setBlocked([...blocked, next]);
    setTerm("");
    setGuardProblem(null);
  };

  const summary =
    baseline === null
      ? map.isError
        ? "unavailable"
        : "loading…"
      : pairs.length === 0
        ? "off"
        : `${pairs.length} rewrite${pairs.length === 1 ? "" : "s"}`;

  const submit = () => {
    setFormProblem(null);
    const trimmedName = name.trim();
    if ([...trimmedName].length > MAX_KEY_NAME) {
      setFormProblem(`Name is limited to ${MAX_KEY_NAME} characters.`);
      return;
    }
    const rpmErr = intLimitProblem(rpm);
    const tpmErr = intLimitProblem(tpm);
    const tokenErr = intLimitProblem(budget);
    setLimitsProblem({ rpm: rpmErr, tpm: tpmErr, budget: tokenErr });
    if (rpmErr || tpmErr) {
      setFormProblem("Rate limits must be whole numbers, or empty for unlimited.");
      return;
    }
    const parsed = parseUsd(budgetUsd);
    if ("problem" in parsed) {
      setBudgetProblem(parsed.problem);
      setFormProblem(parsed.problem);
      return;
    }
    setBudgetProblem(null);
    if (tokenErr) {
      setFormProblem("Token budget must be a whole number, or empty for unlimited.");
      return;
    }
    const clean = pairs.map((p) => ({ from: p.from.trim(), to: p.to }));
    const invalid = validateMap(clean, refs, new Map((baseline ?? []).map((p) => [p.from, p.to])));
    if (invalid !== null) {
      setProblem(invalid);
      setFormProblem(invalid);
      return;
    }
    setProblem(null);
    const policy = buildGuardrailsPolicy({ maxPrompt, blocked, scanOutput, redact });
    if ("problem" in policy) {
      setGuardProblem(policy.problem);
      setFormProblem(policy.problem);
      return;
    }
    setGuardProblem(null);
    setFailure(null);
    setBusy(true);
    const patch: UpdateKey = {
      name: trimmedName === "" ? null : trimmedName,
      is_active: active,
      ...(row.kind === "playground" ? {} : { scope }),
      rpm: toCount(rpm),
      tpm: toCount(tpm),
      budget_tokens: toCount(budget),
      budget_micros: parsed.micros,
      budget_window: resets,
      allowed_models: allowed.length === 0 ? null : allowed,
      expires_at: fromDateInput(expires),
      guardrails: policy.guardrails,
      team_id: team === "" ? null : team,
    };
    void (async () => {
      try {
        await patchKey.mutateAsync({ id: row.id, patch });
        if (baseline !== null && mapKey(clean) !== mapKey(baseline)) {
          await putMap.mutateAsync(clean);
        }
        onClose();
      } catch (error) {
        setFailure(error);
        setBusy(false);
      }
    })();
  };

  const toggleActive = () => {
    const next = !active;
    setFailure(null);
    void (async () => {
      try {
        await patchKey.mutateAsync({ id: row.id, patch: { is_active: next } });
        setActive(next);
      } catch (error) {
        setFailure(error);
      }
    })();
  };

  const rotate = () => {
    setRotateError(null);
    setRotating(true);
    void (async () => {
      let created: NewKey | null = null;
      try {
        created = await api.post<NewKey>("/api/keys", {
          name: row.name,
          team_id: row.team_id ?? null,
        });
        await api.patch<KeyResult>(`/api/keys/${created.id}`, {
          is_active: true,
          ...(row.kind === "playground" ? {} : { scope: row.scope }),
          rpm: row.rpm,
          tpm: row.tpm,
          budget_tokens: row.budget_tokens,
          budget_micros: row.budget_micros,
          budget_window: row.budget_window,
          allowed_models: row.allowed_models,
          expires_at: row.expires_at,
          guardrails: row.guardrails,
        } satisfies UpdateKey);
        const models = map.data ?? [];
        if (models.length > 0) {
          await api.put<{ data?: KeyModelMap[] }>(`/api/keys/${created.id}/models`, { models });
        }
        await api.patch<KeyResult>(`/api/keys/${row.id}`, { is_active: false });
        setActive(false);
        void client.invalidateQueries({ queryKey: qk.keys });
        void client.invalidateQueries({ queryKey: qk.system });
        void client.invalidateQueries({ queryKey: qk.keyModels(created.id) });
        setRotated(created);
        setRotateConfirm(false);
      } catch (error) {
        if (created !== null) {
          await api.patch<KeyResult>(`/api/keys/${created.id}`, { is_active: false }).catch(
            () => undefined,
          );
          void client.invalidateQueries({ queryKey: qk.keys });
        }
        setRotateError(error);
      } finally {
        setRotating(false);
      }
    })();
  };

  const hasUsdBudget = row.budget_micros > 0;
  const hasTokenBudget = row.budget_tokens > 0;
  const usdShare = hasUsdBudget ? Math.min(100, (row.spent_micros / row.budget_micros) * 100) : 0;
  const tokShare = hasTokenBudget
    ? Math.min(100, (row.spent_tokens / row.budget_tokens) * 100)
    : 0;
  const currentReached =
    (hasUsdBudget && row.spent_micros >= row.budget_micros) ||
    (hasTokenBudget && row.spent_tokens >= row.budget_tokens);
  const currentWindowLabel = WINDOW_NOW[row.budget_window] ?? "total";
  const expired = row.expires_at !== null && row.expires_at <= Date.now() / 1000;
  const teamLabel = row.team_id
    ? (teams.data?.find((t) => t.id === row.team_id)?.name ?? row.team_id.slice(0, 8))
    : "Shared";
  const allowedLabel =
    row.allowed_models === null || row.allowed_models.length === 0
      ? "All models"
      : `${row.allowed_models.length} ${row.allowed_models.length === 1 ? "model" : "models"}`;
  const mappedCount = row.models?.length ?? 0;
  const rateLabel =
    row.rpm === 0 && row.tpm === 0
      ? "Unlimited"
      : `${row.rpm === 0 ? "∞" : compact(row.rpm)} RPM · ${row.tpm === 0 ? "∞" : compact(row.tpm)} TPM`;

  return (
    <>
      <Modal
        title={row.name ?? "Unnamed key"}
        description={`Key settings · ${row.id}`}
        variant="drawer"
        width="lg"
        open
        dirty={isDirty}
        onClose={onClose}
        footer={({ requestClose, dirty }) => (
          <>
            {formProblem ? (
              <span role="alert" className="w-full text-small text-neg">
                {formProblem}
              </span>
            ) : null}
            {!dirty ? (
              <Link
                to="/quickstart"
                onClick={onClose}
                className="mr-auto inline-flex items-center gap-1 text-small font-medium text-muted hover:text-fg hover:underline"
              >
                Quick start with this key
                <ArrowSquareOutIcon size={13} aria-hidden />
              </Link>
            ) : null}
            <Button onClick={requestClose} disabled={busy}>
              Cancel
            </Button>
            <Button
              variant="primary"
              disabled={nameInvalid}
              loading={busy}
              pendingLabel="Saving…"
              onClick={submit}
            >
              Save changes
            </Button>
          </>
        )}
      >
        <div className="flex flex-col gap-4">
          <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div className="flex flex-wrap items-start justify-between gap-3">
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h3 className="min-w-0 truncate text-lg font-bold text-bgw-ink">
                    {row.name ?? "Unnamed key"}
                  </h3>
                  <span className="rounded-lg border border-bgw-border bg-bgw-elevated px-2 py-0.5 font-mono text-caption text-bgw-muted">
                    {row.id.slice(0, 8)}••••••••
                  </span>
                  <StatusBadge active={active} expired={expired} />
                </div>
                <p className="mt-1 text-caption text-bgw-muted">
                  {teamLabel} · {row.scope === "admin" ? "Admin" : "Inference"} · Created{" "}
                  {createdDay(row.created_at)}
                  {row.expires_at === null ? "" : ` · Expires ${when(row.expires_at)}`}
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  hidden={row.kind === "playground"}
                  disabled={rotating || busy}
                  onClick={() => {
                    setRotateError(null);
                    setRotateConfirm(true);
                  }}
                  className="inline-flex max-sm:h-11 items-center gap-1.5 rounded-lg bg-bgw-primary px-3 py-1.5 text-caption font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover disabled:opacity-60"
                >
                  <ArrowsClockwiseIcon size={14} aria-hidden />
                  Rotate key
                </button>
                <button
                  type="button"
                  onClick={() =>
                    limitsRef.current?.scrollIntoView({ behavior: "smooth", block: "start" })
                  }
                  className="inline-flex max-sm:h-11 items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-elevated px-3 py-1.5 text-caption font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle"
                >
                  <PencilSimpleIcon size={14} aria-hidden />
                  Edit limits
                </button>
              </div>
            </div>

            <div className="mt-4 grid grid-cols-2 gap-3 lg:grid-cols-4">
              <div className="flex flex-col justify-between gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                <span className="text-caption text-bgw-muted">Spend this window</span>
                <span
                  className={cx(
                    "font-mono text-lg font-bold tabular-nums",
                    currentReached ? "text-neg" : "text-bgw-ink",
                  )}
                >
                  {usd(row.spent_micros)}
                </span>
                <span className="text-caption font-mono text-bgw-muted">{currentWindowLabel}</span>
              </div>
              <div className="flex flex-col justify-between gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                <span className="text-caption text-bgw-muted">Tokens</span>
                <span className="font-mono text-lg font-bold tabular-nums text-bgw-ink">
                  {compact(row.spent_tokens)}
                </span>
                <span className="text-caption font-mono text-bgw-muted">
                  {hasTokenBudget ? `of ${compact(row.budget_tokens)}` : "no cap"}
                </span>
              </div>
              <div className="flex flex-col justify-between gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                <span className="text-caption text-bgw-muted">Last used</span>
                <span className="font-mono text-body font-bold tabular-nums text-bgw-ink">
                  {row.last_used_at ? when(row.last_used_at) : "never"}
                </span>
                <span className="truncate text-caption font-mono text-bgw-muted">
                  {mappedCount === 0 ? "no rewrites" : `${mappedCount} rewrites`}
                </span>
              </div>
              <div className="flex flex-col justify-between gap-1.5 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                <span className="text-caption text-bgw-muted">Budget used</span>
                <span
                  className={cx(
                    "font-mono text-lg font-bold tabular-nums",
                    currentReached ? "text-neg" : "text-bgw-sage",
                  )}
                >
                  {hasUsdBudget
                    ? `${Math.round(usdShare)}%`
                    : hasTokenBudget
                      ? `${Math.round(tokShare)}%`
                      : "—"}
                </span>
                {hasUsdBudget || hasTokenBudget ? (
                  <SpendProgressBar
                    share={hasUsdBudget && hasTokenBudget ? Math.max(usdShare, tokShare) : hasUsdBudget ? usdShare : tokShare}
                    reached={currentReached}
                    near={!currentReached && Math.max(usdShare, tokShare) >= 90}
                  />
                ) : (
                  <span className="text-caption font-mono text-bgw-muted">no cap</span>
                )}
              </div>
            </div>
          </section>

          <section
            ref={limitsRef}
            className="scroll-mt-4 rounded-2xl border border-bgw-border bg-bgw-surface p-5"
          >
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div>
                <h2 className="text-body font-bold text-bgw-ink">Access &amp; Guardrails</h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  Scope allowed models, spend caps and rate limits for this key.
                </p>
              </div>
              <span className="text-caption text-bgw-muted">
                {allowedLabel} · {teamLabel}
              </span>
            </div>

            <div className="mt-3 grid grid-cols-1 gap-3 text-caption md:grid-cols-3">
              <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                <div className="font-mono text-caption text-bgw-muted">ALLOWED MODELS</div>
                <div className="mt-1 font-semibold text-bgw-ink">{allowedLabel}</div>
                <div className="mt-0.5 text-caption text-bgw-muted">
                  {mappedCount === 0 ? "No rewrites" : `${mappedCount} rewrite${mappedCount === 1 ? "" : "s"}`}
                  {" · "}
                  {teamLabel}
                </div>
              </div>
              <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                <div className="font-mono text-caption text-bgw-muted">SPEND CAP</div>
                <div className="mt-1 font-semibold text-bgw-ink">
                  {hasUsdBudget ? `${usd(row.spent_micros)} of ${usd(row.budget_micros)}` : "No per-key limit"}
                </div>
                <div className="mt-0.5 text-caption text-bgw-muted">
                  {hasUsdBudget ? `Resets ${currentWindowLabel}` : "Optional hard stop or alert"}
                </div>
              </div>
              <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                <div className="font-mono text-caption text-bgw-muted">RATE LIMIT</div>
                <div className="mt-1 font-mono font-semibold tabular-nums text-bgw-ink">
                  {rateLabel}
                </div>
                <div className="mt-0.5 text-caption text-bgw-muted">Gateway burst protection</div>
              </div>
            </div>

            <div className="mt-4 flex flex-col gap-4 border-t border-bgw-border pt-4">
              <div>
                <SectionLabel>Budgets</SectionLabel>
                <div className="mt-2 grid grid-cols-2 gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                  <div className="flex min-w-0 flex-col gap-1">
                    <Field label="Token budget" hint="Empty = unlimited">
                      <Input
                        type="number"
                        value={budget}
                        onChange={(v) => {
                          setBudget(v);
                          setLimitsProblem((prev) => ({ ...prev, budget: intLimitProblem(v) }));
                        }}
                        placeholder="5000000"
                        ariaLabel="token budget"
                        invalid={limitsProblem.budget !== null}
                        className="tnum"
                        disabled={busy}
                      />
                    </Field>
                    {limitsProblem.budget ? (
                      <span role="alert" className="text-caption text-neg">
                        {limitsProblem.budget}
                      </span>
                    ) : null}
                  </div>
                  <div className="flex min-w-0 flex-col gap-1">
                    <Field label="Budget (USD)" hint="Empty = unlimited">
                      <Input
                        value={budgetUsd}
                        onChange={(v) => {
                          setBudgetUsd(v);
                          setBudgetProblem(null);
                        }}
                        placeholder="1.00"
                        ariaLabel="budget in USD"
                        invalid={budgetProblem !== null}
                        className="tnum"
                        disabled={busy}
                      />
                    </Field>
                    {budgetProblem ? (
                      <span role="alert" className="text-caption text-neg">
                        {budgetProblem}
                      </span>
                    ) : null}
                  </div>
                  <div className="col-span-2">
                    <Field
                      label="Resets"
                      hint="Spend shown is for the current window; budgets are enforced against it"
                    >
                      <Select
                        value={resets}
                        onChange={(v) => setResets(v as BudgetWindow)}
                        ariaLabel="budget reset window"
                        disabled={busy}
                      >
                        <option value="total">Total (never)</option>
                        <option value="daily">Daily</option>
                        <option value="weekly">Weekly</option>
                        <option value="monthly">Monthly</option>
                      </Select>
                    </Field>
                  </div>
                </div>
              </div>

              <div>
                <SectionLabel>Rate limits</SectionLabel>
                <div className="mt-2 grid grid-cols-2 gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                  <div className="flex min-w-0 flex-col gap-1">
                    <Field label="Requests/min" hint="Empty = unlimited">
                      <Input
                        type="number"
                        value={rpm}
                        onChange={(v) => {
                          setRpm(v);
                          setLimitsProblem((prev) => ({ ...prev, rpm: intLimitProblem(v) }));
                        }}
                        placeholder="60"
                        ariaLabel="requests per minute"
                        invalid={limitsProblem.rpm !== null}
                        className="tnum"
                        disabled={busy}
                      />
                    </Field>
                    {limitsProblem.rpm ? (
                      <span role="alert" className="text-caption text-neg">
                        {limitsProblem.rpm}
                      </span>
                    ) : null}
                  </div>
                  <div className="flex min-w-0 flex-col gap-1">
                    <Field label="Tokens/min" hint="Empty = unlimited">
                      <Input
                        type="number"
                        value={tpm}
                        onChange={(v) => {
                          setTpm(v);
                          setLimitsProblem((prev) => ({ ...prev, tpm: intLimitProblem(v) }));
                        }}
                        placeholder="90000"
                        ariaLabel="tokens per minute"
                        invalid={limitsProblem.tpm !== null}
                        className="tnum"
                        disabled={busy}
                      />
                    </Field>
                    {limitsProblem.tpm ? (
                      <span role="alert" className="text-caption text-neg">
                        {limitsProblem.tpm}
                      </span>
                    ) : null}
                  </div>
                </div>
              </div>

              <div>
                <SectionLabel>Model access &amp; rewrites</SectionLabel>
                <div className="mt-2 flex flex-col gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
                  <ModelPicker selected={allowed} onChange={setAllowed} disabled={busy} />

                  <div className="flex min-w-0 flex-col gap-2">
                    <div className="flex items-baseline justify-between gap-3">
                      <span className="text-small font-semibold text-ink-soft">Model mapping</span>
                      <span className="text-caption text-faint tnum">{summary}</span>
                    </div>
                    <span className="text-caption text-faint">
                      Rewrite the model a client sends to a model this gateway serves.
                    </span>

                    {map.isError ? (
                      <ErrorNote error={map.error} onRetry={() => void map.refetch()} />
                    ) : null}

                    {baseline === null ? (
                      map.isError ? null : (
                        <div className="text-small text-faint">loading mapping…</div>
                      )
                    ) : (
                      <>
                        {pairs.length === 0 ? (
                          <div className="text-small text-faint">
                            no rewrites — model names pass through unchanged
                          </div>
                        ) : null}

                        {pairs.map((pair, index) => (
                          <div
                            key={index}
                            className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto] items-center gap-2"
                          >
                            <input
                              value={pair.from}
                              disabled={busy}
                              placeholder="default"
                              aria-label={`mapping ${index + 1} from`}
                              onChange={(e) => setPair(index, { from: e.target.value })}
                              className={cx(control, "font-mono text-small")}
                            />
                            <input
                              list={listId}
                              value={pair.to}
                              disabled={busy}
                              placeholder="provider/model"
                              aria-label={`mapping ${index + 1} to`}
                              onChange={(e) => setPair(index, { to: e.target.value })}
                              className={cx(control, "font-mono text-small")}
                            />
                            <button
                              type="button"
                              disabled={busy}
                              aria-label={`remove mapping ${index + 1}`}
                              onClick={() => setPairs(pairs.filter((_, i) => i !== index))}
                              className="h-8 w-7 max-sm:h-11 max-sm:w-11 rounded-md text-muted hover:bg-[var(--color-neg-tint)] hover:text-neg"
                            >
                              ×
                            </button>
                          </div>
                        ))}

                        <datalist id={listId}>
                          {targets.map((ref) => (
                            <option key={ref} value={ref} />
                          ))}
                        </datalist>

                        <div>
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => setPairs([...pairs, { from: "", to: "" }])}
                            className="inline-flex max-sm:min-h-11 items-center text-small text-muted underline underline-offset-2 hover:text-fg"
                          >
                            Add mapping
                          </button>
                        </div>
                      </>
                    )}

                    {problem ? (
                      <span role="alert" className="text-small text-neg">
                        {problem}
                      </span>
                    ) : null}
                  </div>
                </div>
              </div>
            </div>
          </section>

          <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <h2 className="text-body font-bold text-bgw-ink">Identity &amp; access</h2>
            <p className="mt-0.5 text-caption text-bgw-muted">
              How this key is named, scoped and assigned to a team.
            </p>
            <div className="mt-3 flex flex-col gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
              <div className="flex min-w-0 flex-col gap-1">
                <Field label="Name" hint="How this key appears in logs and budgets">
                  <Input
                    value={name}
                    onChange={(value) => {
                      setName(value);
                      setFailure(null);
                    }}
                    placeholder="empty = unnamed"
                    ariaLabel="key name"
                    invalid={nameInvalid}
                    disabled={busy}
                  />
                </Field>
                <span
                  role={nameInvalid ? "alert" : undefined}
                  className={cx("text-caption tnum", nameInvalid ? "text-neg" : "text-faint")}
                >
                  {nameInvalid
                    ? `a key name is limited to ${MAX_KEY_NAME} characters`
                    : `${[...name.trim()].length}/${MAX_KEY_NAME} characters · empty means unnamed`}
                </span>
              </div>

              <div className="flex items-center gap-2 text-body text-fg">
                <Checkbox
                  rootRef={first}
                  checked={active}
                  ariaLabel="key active"
                  onChange={setActive}
                />
                Active
                <span className="text-caption text-faint">
                  {active ? "accepting requests" : "every request is rejected with 403"}
                </span>
              </div>

              <div className="flex min-w-0 flex-col gap-1.5">
                <span className="text-small font-semibold text-ink-soft">Scope</span>
                {row.kind === "playground" ? (
                  <span className="text-small text-muted">
                    Inference, fixed — the playground key is accepted on /v1 only from the
                    playground, and cannot administer the gateway.
                  </span>
                ) : (
                  <>
                    <Segmented
                      options={SCOPES}
                      value={scope}
                      onChange={setScope}
                      ariaLabel="key scope"
                      aria-describedby={scopeHintId}
                      disabled={busy}
                    />
                    <span id={scopeHintId} className="text-caption text-faint">
                      Admin keys manage the gateway and cannot spend tokens; inference keys call /v1
                      and obey limits and guardrails.
                    </span>
                  </>
                )}
              </div>

              <div className="grid gap-3 sm:grid-cols-2">
                <Field label="Team" hint="Instance-wide unless assigned">
                  <Select value={team} onChange={setTeam} ariaLabel="key team" disabled={busy}>
                    <option value="">Instance-wide</option>
                    {(teams.data ?? []).map((t) => (
                      <option key={t.id} value={t.id}>
                        {t.name}
                      </option>
                    ))}
                  </Select>
                </Field>

                <Field label="Expires" hint="Empty = never">
                  <DateInput
                    value={expires}
                    onChange={setExpires}
                    ariaLabel="expiry date"
                    disabled={busy}
                  />
                </Field>
              </div>
            </div>
          </section>

          <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div className="flex items-baseline justify-between gap-3">
              <div>
                <h2 className="text-body font-bold text-bgw-ink">Guardrails</h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  Case-insensitive substring match, no regex. A hit refuses the request.
                </p>
              </div>
              <span className="text-caption text-faint tnum">
                {blocked.length}/{MAX_BLOCKED_TERMS}
              </span>
            </div>
            <div className="mt-3 flex flex-col gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-3.5">
              <Field label="Max prompt characters" hint="Empty = unlimited; 0 refuses every prompt">
                <Input
                  type="number"
                  value={maxPrompt}
                  onChange={(v) => {
                    setMaxPrompt(v);
                    setGuardProblem(null);
                  }}
                  placeholder="unlimited"
                  ariaLabel="max prompt characters"
                  className="tnum"
                  disabled={busy}
                />
              </Field>

              <div className="flex min-w-0 flex-col gap-1.5">
                <span className="text-small font-semibold text-ink-soft">Blocked phrases</span>
                <form
                  className="flex items-center gap-2"
                  onSubmit={(e) => {
                    e.preventDefault();
                    addTerm();
                  }}
                >
                  <input
                    value={term}
                    disabled={busy}
                    placeholder="phrase to block"
                    aria-label="blocked phrase"
                    onChange={(e) => {
                      setTerm(e.target.value);
                      setGuardProblem(null);
                    }}
                    className={control}
                  />
                  <Button
                    type="submit"
                    disabled={busy || term.trim() === "" || blocked.length >= MAX_BLOCKED_TERMS}
                  >
                    Add
                  </Button>
                </form>
                {blocked.length === 0 ? (
                  <div className="text-small text-faint">none — every prompt passes through</div>
                ) : (
                  <div className="flex flex-wrap gap-1.5">
                    {blocked.map((phrase) => (
                      <span
                        key={phrase}
                        className="inline-flex max-w-full items-center gap-1 rounded-md border border-bgw-border bg-bgw-surface px-1.5 py-0.5 text-caption text-muted"
                      >
                        <span className="break-all font-mono">{phrase}</span>
                        <button
                          type="button"
                          disabled={busy}
                          aria-label={`remove blocked phrase ${phrase}`}
                          onClick={() => setBlocked(blocked.filter((p) => p !== phrase))}
                          className="max-sm:-m-2.5 max-sm:inline-flex max-sm:size-11 max-sm:items-center max-sm:justify-center text-faint hover:text-neg"
                        >
                          ×
                        </button>
                      </span>
                    ))}
                  </div>
                )}
              </div>

              <div className="flex items-start gap-2 text-body text-fg">
                <Checkbox
                  checked={scanOutput}
                  disabled={busy}
                  ariaLabel="scan responses"
                  onChange={setScanOutput}
                  className="mt-0.5"
                />
                <span>
                  Scan responses
                  <span className="mt-0.5 block text-caption text-faint">
                    A matching response is refused before it reaches the client, and a stream is cut
                    with an error instead of completing. Needs at least one blocked phrase.
                  </span>
                </span>
              </div>

              <div className="flex items-start gap-2 text-body text-fg">
                <Checkbox
                  checked={redact}
                  disabled={busy}
                  ariaLabel="redact PII"
                  onChange={setRedact}
                  className="mt-0.5"
                />
                <span>
                  Redact PII
                  <span className="mt-0.5 block text-caption text-faint">
                    Masks email addresses, phone numbers, card numbers and credential-shaped
                    strings in the prompt before it is sent and in response text before the client
                    reads it, streamed text included (rewritten with a bounded carry). Tool-call
                    argument deltas are not rewritten. Off by default.
                  </span>
                </span>
              </div>

              {guardProblem ? (
                <span role="alert" className="text-small text-neg">
                  {guardProblem}
                </span>
              ) : null}
            </div>
          </section>

          <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <h2 className="text-body font-bold text-bgw-ink">Key Lifecycle</h2>
            <p className="mt-1 text-caption text-bgw-muted">
              Disable temporarily to pause traffic, or revoke permanently to invalidate the SHA-256
              hash.
            </p>
            <div className="mt-3 flex flex-col gap-2">
              <button
                type="button"
                disabled={patchKey.isPending || busy}
                onClick={toggleActive}
                className="w-full max-sm:h-11 rounded-lg border border-bgw-border bg-bgw-elevated px-3 py-2 text-caption font-semibold text-bgw-ink transition-colors hover:bg-bgw-subtle disabled:opacity-60"
              >
                {patchKey.isPending ? "Working…" : active ? "Disable key" : "Enable key"}
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => setRevoking(true)}
                className="inline-flex w-full max-sm:h-11 items-center justify-center gap-1.5 rounded-lg border border-[var(--color-neg-line)] bg-bgw-primary-soft px-3 py-2 text-caption font-semibold text-bgw-primary transition-colors hover:bg-bgw-primary hover:text-bgw-on-primary disabled:opacity-60"
              >
                <TrashIcon size={14} aria-hidden />
                Revoke key permanently
              </button>
            </div>
          </section>

          <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h2 className="text-body font-bold text-bgw-ink">Recent activity</h2>
                <p className="mt-0.5 text-caption text-bgw-muted">
                  This gateway exposes spend counters per key, not per-key request rows.
                </p>
              </div>
              <Link
                to="/activity"
                className="inline-flex items-center gap-1 text-caption font-semibold text-bgw-primary hover:underline"
              >
                Activity
                <ArrowSquareOutIcon size={12} aria-hidden />
              </Link>
            </div>
            <dl className="mt-3 grid grid-cols-2 gap-3 text-caption">
              <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3">
                <dt className="font-mono text-caption text-bgw-muted">TOKENS THIS WINDOW</dt>
                <dd className="mt-1 font-mono tabular-nums text-bgw-ink">
                  {compact(row.spent_tokens)}
                </dd>
              </div>
              <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3">
                <dt className="font-mono text-caption text-bgw-muted">SPEND THIS WINDOW</dt>
                <dd className="mt-1 font-mono tabular-nums text-bgw-ink">
                  {usd(row.spent_micros)}
                </dd>
              </div>
              <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3">
                <dt className="font-mono text-caption text-bgw-muted">LAST USED</dt>
                <dd className="mt-1 font-mono tabular-nums text-bgw-ink">
                  {row.last_used_at ? when(row.last_used_at) : "never"}
                </dd>
              </div>
              <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3">
                <dt className="font-mono text-caption text-bgw-muted">STATUS</dt>
                <dd className="mt-1 font-mono text-bgw-ink">{statusOf(row).label}</dd>
              </div>
            </dl>
          </section>

          <div className="flex flex-wrap items-center justify-between gap-3 border-t border-bgw-border pt-3 text-caption text-faint">
            <span className="break-all font-mono">{row.id}</span>
            <span>0 or empty limits mean unlimited, except max prompt characters</span>
          </div>

          {failure ? <InlineError error={failure} /> : null}
        </div>
      </Modal>

      <ConfirmDialog
        open={revoking}
        title="Revoke key"
        message={
          <>
            Revoke <span className="font-mono">{row.name ?? row.id}</span> permanently? The key stops
            authenticating immediately, and its id, spend and quota history are removed. This cannot
            be undone.
          </>
        }
        confirmLabel="Revoke key"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          remove.mutate(row.id, { onSuccess: onClose });
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setRevoking(false);
          }
        }}
      />

      <ConfirmDialog
        open={rotateConfirm}
        title="Rotate key"
        message={
          <>
            Rotate <span className="font-mono">{row.name ?? row.id}</span>? A replacement key with
            the same scope, limits, models and guardrails is minted and shown once, and this key is
            disabled. Its spend history stays on the old key.
            {isDirty ? " Unsaved edits in this panel are not carried over." : ""}
          </>
        }
        confirmLabel={rotating ? "Rotating…" : "Rotate key"}
        busy={rotating}
        error={rotateError}
        onConfirm={rotate}
        onClose={() => {
          if (!rotating) {
            setRotateError(null);
            setRotateConfirm(false);
          }
        }}
      />

      {rotated ? (
        <Modal
          title="Key rotated"
          variant="dialog"
          width="sm"
          open
          onClose={onClose}
          description="Copy the new secret now — it is stored hashed and will not be shown again. The previous key is disabled."
          footer={
            <Button variant="primary" onClick={onClose}>
              Done
            </Button>
          }
        >
          <div className="flex flex-col gap-3">
            <CopyChip value={rotated.key} label="new API key" className="w-full" />
            <p className="text-small text-muted">
              Swap it into your clients, then delete the disabled key from the API keys list when
              you are done.
            </p>
          </div>
        </Modal>
      ) : null}
    </>
  );
}
