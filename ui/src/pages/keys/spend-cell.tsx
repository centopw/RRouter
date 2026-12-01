import type { ReactNode } from "react";
import { Badge, cx } from "../../components/ui";
import { compact, usd, when } from "../../lib/format";
import type { BudgetWindow, Guardrails, KeyResult } from "../../lib/api";

/** Spend counters are already scoped to the key's window; this only names that window. */
export const WINDOW_NOW: Record<BudgetWindow, string | null> = {
  total: null,
  daily: "today",
  weekly: "this week",
  monthly: "this month",
};

const EXPIRING_SOON_SECS = 7 * 86_400;

/** Inactive outranks expired: a disabled key is off whatever its date says. */
export function statusOf(row: KeyResult): {
  label: string;
  tone: "pos" | "neutral" | "warn";
  dot: "pos" | "warn" | "muted";
} {
  if (!row.is_active) return { label: "disabled", tone: "neutral", dot: "muted" };
  if (row.expires_at !== null && row.expires_at <= Date.now() / 1000) {
    return { label: "expired", tone: "warn", dot: "warn" };
  }
  return { label: "active", tone: "pos", dot: "pos" };
}

export function createdDay(ts: number): string {
  return new Date(ts * 1000).toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
  });
}

export function modelScopeLabel(row: KeyResult): string {
  const allowed = row.allowed_models;
  const mapped = row.models?.length ?? 0;
  const scope =
    allowed === null || allowed.length === 0
      ? "all models"
      : `${allowed.length} ${allowed.length === 1 ? "model" : "models"}`;
  return mapped > 0 ? `${scope} · ${mapped} mapped` : scope;
}

/** Everything hidden by a narrow breakpoint, kept as the row's title/aria summary. */
export function rowSummary(row: KeyResult, team: string | null | undefined): string {
  const limits = [
    row.rpm > 0 ? `${compact(row.rpm)} rpm` : "unlimited rpm",
    row.tpm > 0 ? `${compact(row.tpm)} tpm` : "unlimited tpm",
    row.budget_tokens > 0 ? `${compact(row.budget_tokens)} tokens` : "unlimited tokens",
    row.budget_micros > 0 ? `${usd(row.budget_micros)} budget` : null,
  ]
    .filter((part): part is string => part !== null)
    .join(" · ");
  const models = modelScopeLabel(row);
  return [
    `team ${team ?? "shared"}`,
    `spend ${usd(row.spent_micros)} · ${compact(row.spent_tokens)} tokens used`,
    `limits ${limits}`,
    `models ${models}`,
    `created ${when(row.created_at)}`,
  ].join(" · ");
}

/**
 * Status is text, not a coloured pill: the normal case is "active", so tinting it would
 * colour every row. Only an expiry that needs action shows state colour.
 */
export function StatusCell({ row }: { row: KeyResult }) {
  const { label } = statusOf(row);
  const title = [
    row.is_active ? "accepting requests" : "every request is rejected with 403",
    row.expires_at === null ? "never expires" : `expires ${when(row.expires_at)}`,
  ].join(" · ");
  return (
    <span
      title={title}
      className={cx("text-small", label === "expired" ? "text-warn-ink" : "text-muted")}
    >
      {label}
    </span>
  );
}

/** Displays upcoming (or elapsed on a disabled key) expiration dates. */
export function ExpiryBadge({
  expiresAt,
  isActive,
}: {
  expiresAt: number | null;
  isActive: boolean;
}) {
  if (expiresAt === null) return null;
  const nowSecs = Date.now() / 1000;
  const elapsed = expiresAt <= nowSecs;
  // Active expired keys already read "expired" in the status column.
  if (elapsed && isActive) return null;
  const soon = !elapsed && expiresAt - nowSecs <= EXPIRING_SOON_SECS;
  return (
    <Badge
      tone={soon ? "warn" : "neutral"}
      className="tnum"
      title={elapsed ? `expired ${when(expiresAt)}` : `expires ${when(expiresAt)}`}
    >
      {elapsed ? `expired ${createdDay(expiresAt)}` : `exp ${createdDay(expiresAt)}`}
    </Badge>
  );
}

/** One key's identity: name (the row's detail affordance), prefix, kind, expiry, scope. */
export function KeyCell({
  row,
  team,
  onOpen,
}: {
  row: KeyResult;
  team?: string | null;
  /** Omit to render the name as plain text (no detail surface on this screen). */
  onOpen?: () => void;
}) {
  const scope = modelScopeLabel(row);
  const playground = row.kind === "playground";
  const label = row.name ?? row.id.slice(0, 10);
  const name = row.name ? (
    <span className="min-w-0 truncate">{row.name}</span>
  ) : (
    <span className="min-w-0 truncate font-normal text-muted">unnamed</span>
  );
  return (
    <div className="min-w-0">
      <div className="flex min-w-0 items-center gap-2">
        {onOpen ? (
          <button
            type="button"
            onClick={onOpen}
            title={rowSummary(row, team)}
            aria-label={`Open settings for ${label}`}
            className="min-w-0 truncate rounded-sm text-left text-body font-medium text-fg underline-offset-2 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
          >
            {name}
          </button>
        ) : (
          <span className="min-w-0 truncate text-body font-medium text-fg">{name}</span>
        )}
        {playground ? (
          <Badge title="issued by the gateway; /v1 accepts it only from the playground">
            playground
          </Badge>
        ) : null}
        {row.scope === "admin" ? (
          <Badge title="manages the gateway; cannot call /v1 or spend tokens">admin</Badge>
        ) : null}
        <ExpiryBadge expiresAt={row.expires_at} isActive={row.is_active} />
      </div>
      <div className="mt-0.5 flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-0.5 text-caption text-faint">
        <span className="shrink-0 font-mono" title={`key id ${row.id}`}>
          {row.id.slice(0, 10)}
        </span>
        <span aria-hidden>·</span>
        <span className="shrink-0 tnum" title={`created ${when(row.created_at)}`}>
          {createdDay(row.created_at)}
        </span>
        <span aria-hidden>·</span>
        <span className="min-w-0 truncate" title={scope}>
          {scope}
        </span>
      </div>
    </div>
  );
}

/** Recency is context, not signal: no colour, and a key that never ran says so. */
export function LastUsedCell({ lastUsedAt }: { lastUsedAt?: number }) {
  if (!lastUsedAt) return <span className="text-faint">never</span>;
  return <span className="tnum text-muted">{when(lastUsedAt)}</span>;
}

/** Shared keys are the default, so they stay plain text; an assigned team is named. */
export function TeamCell({ team }: { team: string | null }) {
  return (
    <span
      className={cx("block min-w-0 truncate text-small", team === null ? "text-faint" : "text-fg")}
      title={team === null ? "not assigned to a team; serves instance-wide keys" : `team ${team}`}
    >
      {team ?? "Shared"}
    </span>
  );
}

/** Dense neutral chips keep repeated limits scannable without a wall of separators. */
function LimitChip({ children, title }: { children: ReactNode; title?: string }) {
  return (
    <span
      title={title}
      className="inline-flex items-center rounded-md border border-line px-1.5 py-0.5 text-caption leading-4 text-muted tnum"
    >
      {children}
    </span>
  );
}

/** Faint table marker; the tooltip spells out every check the key carries. */
function Guarded({ guardrails }: { guardrails: Guardrails }) {
  const cap = guardrails.max_prompt_chars;
  // Defaults are dropped on the wire, so a policy that only caps prompts has no `blocked`.
  const blocked = guardrails.blocked ?? [];
  if (
    cap === undefined &&
    blocked.length === 0 &&
    !guardrails.scan_output &&
    !guardrails.redact_pii
  ) {
    return null;
  }
  const limits = [
    cap === undefined ? "prompt length: unlimited" : `prompt: at most ${compact(cap)} chars`,
    blocked.length === 0 ? "no blocked phrases" : `blocked: ${blocked.join(", ")}`,
    guardrails.scan_output ? "responses scanned too — a hit blocks the reply" : "prompts only",
    guardrails.redact_pii ? "PII redacted in prompts and response text, including streams" : null,
  ].filter((line): line is string => line !== null);
  return (
    <Badge title={limits.join("\n")}>
      {blocked.length > 0 ? `${blocked.length} blocked` : "guarded"}
    </Badge>
  );
}

export function LimitsCell({ row }: { row: KeyResult }) {
  const parts: Array<[number, string]> = [
    [row.rpm, "rpm"],
    [row.tpm, "tpm"],
    [row.budget_tokens, "tokens"],
  ];
  const limited = parts.filter(([value]) => value > 0);
  const hasBudget = row.budget_micros > 0;
  const resetWindow =
    (hasBudget || row.budget_tokens > 0) && row.budget_window !== "total"
      ? row.budget_window
      : null;
  const summary = [
    ...parts.map(([value, unit]) => (value > 0 ? `${compact(value)} ${unit}` : `unlimited ${unit}`)),
    hasBudget ? `${usd(row.budget_micros)} USD budget` : null,
    resetWindow ? `resets ${resetWindow}` : null,
    row.guardrails ? "guarded" : null,
  ]
    .filter((part): part is string => part !== null)
    .join(" · ");
  return (
    <div className="flex min-w-0 flex-col gap-1" title={summary}>
      <div className="flex flex-wrap items-center gap-1">
        {limited.length === 0 && !hasBudget ? (
          <span className="text-caption text-faint">No per-key limits</span>
        ) : null}
        {limited.map(([value, unit]) => (
          <LimitChip key={unit} title={summary}>
            {compact(value)} {unit}
          </LimitChip>
        ))}
        {hasBudget ? <LimitChip title={summary}>{usd(row.budget_micros)} budget</LimitChip> : null}
        {resetWindow ? <LimitChip title="budget reset window">{resetWindow}</LimitChip> : null}
        {row.guardrails ? <Guarded guardrails={row.guardrails} /> : null}
      </div>
    </div>
  );
}

/**
 * A budget bar is information only when a budget exists, so it is drawn only then; its
 * fill is neutral until the spend is close to, or past, the limit.
 */
export function SpendProgressBar({
  share,
  reached,
  near = false,
}: {
  share: number;
  reached: boolean;
  near?: boolean;
}) {
  const pct = Math.min(100, Math.max(0, share));
  return (
    <span className="mt-1.5 block h-1 w-full overflow-hidden rounded-full bg-[var(--color-rule)]">
      <span
        className="block h-full rounded-full"
        style={{
          width: `${pct > 0 ? Math.max(2, pct) : 0}%`,
          background: reached
            ? "var(--color-neg)"
            : near
              ? "var(--color-warn)"
              : "var(--color-muted)",
        }}
      />
    </span>
  );
}

/** Money & token usage against the budget that is set, right-aligned, tabular. */
export function SpendCell({ row }: { row: KeyResult }) {
  const now = WINDOW_NOW[row.budget_window];
  const hasUsdBudget = row.budget_micros > 0;
  const hasTokenBudget = row.budget_tokens > 0;
  const usdReached = hasUsdBudget && row.spent_micros >= row.budget_micros;
  const tokenReached = hasTokenBudget && row.spent_tokens >= row.budget_tokens;
  const reached = usdReached || tokenReached;

  const usdShare = hasUsdBudget ? Math.min(100, (row.spent_micros / row.budget_micros) * 100) : 0;
  const tokenShare = hasTokenBudget
    ? Math.min(100, (row.spent_tokens / row.budget_tokens) * 100)
    : 0;
  const share =
    hasUsdBudget && hasTokenBudget
      ? Math.max(usdShare, tokenShare)
      : hasUsdBudget
        ? usdShare
        : tokenShare;
  const near = !reached && share >= 90;

  const dollarNote = hasUsdBudget
    ? `${usd(row.spent_micros)} of ${usd(row.budget_micros)} USD used`
    : `${usd(row.spent_micros)} USD used · no USD budget`;
  const tokenNote = hasTokenBudget
    ? `${compact(row.spent_tokens)} of ${compact(row.budget_tokens)} tokens used`
    : `${compact(row.spent_tokens)} tokens used · no token budget`;
  const title = [dollarNote, tokenNote, ...(now ? [`resets ${row.budget_window}`] : [])].join(" · ");

  return (
    <div className="min-w-0 text-right" title={title}>
      <div className="tnum">
        <span className={cx("text-body font-semibold", reached ? "text-neg" : "text-fg")}>
          {usd(row.spent_micros)}
        </span>
        {hasUsdBudget ? (
          <span className="text-caption text-faint"> / {usd(row.budget_micros)}</span>
        ) : null}
      </div>
      <div className={cx("text-caption tnum", reached ? "text-neg" : "text-faint")}>
        {hasTokenBudget
          ? `${compact(row.spent_tokens)} / ${compact(row.budget_tokens)} tok`
          : `${compact(row.spent_tokens)} tok`}
      </div>
      {hasUsdBudget || hasTokenBudget ? (
        <>
          <SpendProgressBar share={share} reached={reached} near={near} />
          <div className="mt-1 text-caption text-faint">
            {reached ? <span className="text-neg">budget reached</span> : now ?? "total"}
          </div>
        </>
      ) : null}
    </div>
  );
}
