import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { Link } from "react-router-dom";
import * as Popover from "@radix-ui/react-popover";
import {
  CaretDown,
  DotsThree,
  Plus,
} from "@phosphor-icons/react";
import { HealthBadge } from "../../components/molecules/HealthBadge";
import { ProviderIcon } from "../../components/provider-icon";
import { PaginationBar } from "../../components/table";
import { Badge, Button, Dot, ErrorNote, Meter, barText, cx } from "../../components/ui";
import {
  type AccountQuotaRow,
  type AccountSubscription,
  type Connection,
  type ModelProvider,
  type OAuthProvider,
} from "../../lib/api";
import { compact, ms } from "../../lib/format";
import { useMedia } from "../../lib/media";
import { refusalView } from "../../lib/refusal";
import { accountRisk } from "../usage/pace";
import { quotaBars, resetsIn, worstQuotaBar, type QuotaBar } from "../usage/quota";
import { AccountNameLink } from "./account-preview";
import {
  accountSentence,
  accountStatus,
  connectionLabel,
  derivedIdentifiers,
  hostOf,
  isCustomConnection,
  protocolLabel,
  providerOptions,
  providerSentence,
  subscriptionUnavailableText,
  type AccountStatus,
  type AccountTraffic24h,
  type ConnectionTestResult,
  type ProviderFilter,
  type ProviderGroup,
  type ProvidersSummary,
} from "./types";

export function AccountCell({
  connection,
  display,
  custom,
}: {
  connection: Connection;
  display: string;
  custom: boolean;
}) {
  const derived = derivedIdentifiers(connection, display).filter(
    (part) => part.text !== `${display} (OAuth)`,
  );
  const host = connection.base_url_override ? hostOf(connection.base_url_override) : null;
  const name = custom ? null : connection.name;
  const primary = name ?? host ?? derived[0]?.text ?? null;
  const title = [
    primary,
    ...derived.filter((part) => part.text !== primary).map((part) => part.text),
    host && host !== primary ? host : null,
    custom ? protocolLabel(connection.provider) : null,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <span
      className={cx("block min-w-0 truncate", name ? "text-fg" : "text-muted")}
      title={title || undefined}
    >
      {primary ?? <span className="text-faint">unnamed</span>}
    </span>
  );
}

export function ProvidersKpiRow({
  summary,
  healthyProviders,
  attentionProviders,
  disabledProviders,
  connectedProviders,
  filter,
  onFilter,
  trafficLoaded,
  trafficFailed,
  onRetryTraffic,
  onAddProvider,
  onQuickApiKey,
}: {
  summary: ProvidersSummary;
  connectedProviders: number;
  healthyProviders: number;
  attentionProviders: number;
  disabledProviders: number;
  filter: ProviderFilter;
  onFilter: (next: ProviderFilter) => void;
  trafficLoaded: boolean;
  trafficFailed: boolean;
  onRetryTraffic: () => void;
  onAddProvider: () => void;
  onQuickApiKey: () => void;
}) {
  const toggle = (id: ProviderFilter) => onFilter(filter === id ? "connected" : id);
  const stats: Array<{ id: ProviderFilter; label: string; value: number; detail: string }> = [
    {
      id: "connected",
      label: "Connected",
      value: connectedProviders,
      detail:
        summary.total === 0
          ? "Nothing connected"
          : `${summary.total} account${summary.total === 1 ? "" : "s"}`,
    },
    {
      id: "healthy",
      label: "Healthy",
      value: healthyProviders,
      detail:
        summary.expected === 0
          ? "No enabled accounts"
          : summary.attention === 0
            ? "All routing"
            : `${summary.ready} of ${summary.expected} ready`,
    },
    {
      id: "attention",
      label: "Need attention",
      value: attentionProviders,
      detail:
        summary.attention === 0
          ? "Everything is routing"
          : summary.severe > 0
            ? `${summary.severe} failing · review`
            : "Degraded · review",
    },
    {
      id: "disabled",
      label: "Off",
      value: disabledProviders,
      detail:
        summary.disabled === 0
          ? "None turned off"
          : `${summary.disabled} account${summary.disabled === 1 ? "" : "s"} disabled`,
    },
  ];

  return (
    <div className="mb-5 grid grid-cols-1 items-stretch gap-4 lg:grid-cols-12">
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-4 lg:col-span-7">
        {stats.map((stat) => (
          <button
            key={stat.id}
            type="button"
            aria-pressed={filter === stat.id}
            onClick={() => toggle(stat.id)}
            className={cx(
              "flex flex-col justify-between gap-2 rounded-2xl border bg-bgw-surface p-4 text-left transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
              filter === stat.id ? "border-bgw-primary" : "border-bgw-border hover:border-bgw-strong",
            )}
          >
            <span className="text-xs text-bgw-muted">{stat.label}</span>
            <span className="block">
              <span
                className={cx(
                  "block text-2xl font-bold tabular-nums",
                  stat.id === "healthy" ? "text-bgw-sage" : "text-bgw-ink",
                )}
              >
                {stat.value}
              </span>
              <span
                className={cx(
                  "mt-0.5 block truncate text-[11px]",
                  stat.id === "healthy" && summary.attention === 0 && summary.expected > 0
                    ? "font-medium text-bgw-sage"
                    : "text-bgw-muted",
                )}
                title={stat.detail}
              >
                {stat.detail}
              </span>
            </span>
          </button>
        ))}
      </div>
      <div className="flex flex-col justify-between gap-2.5 rounded-2xl border border-bgw-border bg-bgw-surface p-4 lg:col-span-5">
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-xs font-bold uppercase tracking-wider text-bgw-muted">
            Quick connect
          </h2>
          {trafficFailed ? (
            <button
              type="button"
              onClick={onRetryTraffic}
              className="text-[11px] text-[var(--color-neg-ink)] underline underline-offset-2 hover:text-bgw-ink"
            >
              Usage unavailable — retry
            </button>
          ) : !trafficLoaded ? (
            <span className="text-[11px] text-bgw-muted">Loading usage…</span>
          ) : summary.traffic24h.errors > 0 ? (
            <span className="font-mono text-[11px] tabular-nums text-bgw-amber">
              {compact(summary.traffic24h.errors)} errors (24h)
            </span>
          ) : (
            <span className="font-mono text-[11px] tabular-nums text-bgw-sage">
              0 errors (24h)
            </span>
          )}
        </div>
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <button
            type="button"
            onClick={onAddProvider}
            className="rounded-xl border border-bgw-border bg-bgw-elevated p-2.5 text-left transition-colors hover:border-bgw-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
          >
            <div className="text-xs font-bold text-bgw-ink">OAuth Account</div>
            <div className="text-[11px] text-bgw-muted">Claude, Gemini, Codex</div>
          </button>
          <button
            type="button"
            onClick={onQuickApiKey}
            className="rounded-xl border border-bgw-border bg-bgw-elevated p-2.5 text-left transition-colors hover:border-bgw-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
          >
            <div className="text-xs font-bold text-bgw-ink">API Key Endpoint</div>
            <div className="text-[11px] text-bgw-muted">OpenAI / Anthropic compat</div>
          </button>
        </div>
      </div>
    </div>
  );
}

function ConnectionMenu({
  connection,
  display,
  scope,
  testing,
  onConfigure,
  onTest,
  onToggle,
  onRemove,
}: {
  connection: Connection;
  display: string;
  scope: string;
  testing: boolean;
  onConfigure: () => void;
  onTest: () => void;
  onToggle: () => void;
  onRemove: () => void;
}) {
  const surface = useRef<HTMLDivElement>(null);
  const items = () =>
    [...(surface.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? [])];
  const focusItem = (index: number) => {
    const list = items();
    if (list.length === 0) return;
    list[(index + list.length) % list.length]?.focus();
  };
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const index = items().indexOf(document.activeElement as HTMLElement);
    if (event.key === "ArrowDown") {
      event.preventDefault();
      focusItem(index + 1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      focusItem(index <= 0 ? -1 : index - 1);
    } else if (event.key === "Home") {
      event.preventDefault();
      focusItem(0);
    } else if (event.key === "End") {
      event.preventDefault();
      focusItem(-1);
    }
  };
  const row =
    "flex h-8 items-center rounded-[var(--radius-input)] px-2 text-left text-small text-fg hover:bg-surface-3 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-[var(--color-focus-ring)]";
  const label = connectionLabel(connection, display);
  const entry = (text: string, onClick: () => void, danger = false, disabled = false) => (
    <Popover.Close asChild>
      <button
        type="button"
        role="menuitem"
        tabIndex={-1}
        onClick={onClick}
        disabled={disabled}
        className={cx(
          row,
          danger && "text-[var(--color-neg-ink)] hover:bg-[var(--color-neg-tint)]",
          disabled && "opacity-60",
        )}
      >
        {text}
      </button>
    </Popover.Close>
  );
  return (
    <Popover.Root>
      <Popover.Trigger asChild>
        <button
          type="button"
          aria-label={`Actions for ${label}`}
          aria-haspopup="menu"
          className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-muted transition-colors hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
        >
          <DotsThree size={18} weight="bold" aria-hidden />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          ref={surface}
          role="menu"
          aria-label={`Actions for ${label}`}
          side="bottom"
          align="end"
          sideOffset={4}
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            window.requestAnimationFrame(() => focusItem(0));
          }}
          onKeyDown={onKeyDown}
          className="popover-panel z-[var(--z-popover-portal)] flex w-56 flex-col rounded-[var(--radius-overlay)] border border-[var(--color-line-strong)] bg-surface p-1 shadow-[var(--shadow-popover)] focus:outline-none"
        >
          <div className="px-2 pb-1.5 pt-1 text-caption leading-relaxed text-faint tnum">
            {scope} · priority {connection.priority} · weight {connection.weight}
          </div>
          <div className="px-2 pb-1.5 text-caption leading-relaxed text-faint">{display}</div>
          {entry("Configure…", onConfigure)}
          {entry(testing ? "Testing…" : "Test", onTest, false, testing)}
          {entry(
            connection.is_active
              ? "Disable"
              : refusalView(connection.refusal)
                ? "Re-enable refused account…"
                : "Enable",
            onToggle,
          )}
          <div className="my-1 border-t border-line" role="separator" />
          {entry("Remove…", onRemove, true)}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}

function LimitBars({
  quota,
  subscription,
  quotaLoaded,
  quotaFailed,
  quotaError,
  isAdmin,
  onRetryLimits,
}: {
  quota?: AccountQuotaRow;
  subscription?: AccountSubscription;
  quotaLoaded: boolean;
  quotaFailed: boolean;
  quotaError?: unknown;
  isAdmin: boolean;
  onRetryLimits: () => void;
}) {
  const bars = quotaBars(quota, subscription);
  if (bars.length > 0) {
    return (
      <ul className="flex min-w-0 flex-col gap-1.5">
        {bars.map((bar) => {
          const reset = resetsIn(bar.resets_at);
          return (
            <li key={bar.id} className="flex min-w-0 flex-col gap-1">
              <span className="flex min-w-0 items-baseline justify-between gap-2 text-caption">
                <span className="min-w-0 truncate text-muted">
                  {bar.label}
                  {reset ? <span className="text-faint"> · {reset}</span> : null}
                </span>
                <span className={cx("shrink-0 tnum", barText(bar.percent))}>{bar.detail}</span>
              </span>
              <Meter percent={bar.percent} label={reset ? `${bar.label}, ${reset}` : bar.label} />
            </li>
          );
        })}
      </ul>
    );
  }
  if (subscription?.error) {
    return (
      <span className="text-caption text-faint">
        {subscriptionUnavailableText(subscription.error)}
      </span>
    );
  }
  if (quotaFailed) {
    return (
      <ErrorNote
        error={quotaError ?? new Error("The quotas and subscription plans did not load.")}
        title="Limits could not be loaded"
        onRetry={onRetryLimits}
        className="px-2.5 py-1.5"
      />
    );
  }
  if (!isAdmin) {
    return (
      <span className="text-caption text-faint" aria-label="Limits unavailable for this role">
        Limits hidden for this role
      </span>
    );
  }
  if (!quotaLoaded) {
    return <span className="text-caption text-faint">Loading limits…</span>;
  }
  return <span className="text-caption text-faint">No limit set — this account is uncapped.</span>;
}

function PaceNote({ subscription }: { subscription?: AccountSubscription }) {
  if (!subscription || subscription.windows.length === 0) return null;
  const risk = accountRisk(subscription, Date.now());
  const alarming = (risk?.windows ?? []).filter(
    (entry) => entry.pace.state === "on_pace_to_hit" || entry.pace.state === "exhausted",
  );
  if (alarming.length === 0) return null;
  return (
    <li className="text-caption text-[var(--color-warn)]">
      At this pace,{" "}
      {alarming
        .map((entry) => `${entry.window.label} ${entry.pace.state === "exhausted" ? "is already used up" : "runs out before it resets"}`)
        .join("; ")}
      .
    </li>
  );
}

function StatusCell({
  connection,
  status,
  testing,
  lastTest,
}: {
  connection: Connection;
  status: AccountStatus;
  testing: boolean;
  lastTest: ConnectionTestResult | null;
}) {
  if (testing) {
    return (
      <span role="status" className="flex min-w-0 items-center gap-1.5 text-caption text-muted">
        <Dot tone="muted" />
        <span className="truncate">Testing…</span>
      </span>
    );
  }

  if (lastTest) {
    return (
      <span role="status" className="flex min-w-0 items-center gap-1.5 text-caption tnum">
        <Dot tone={lastTest.ok ? "pos" : "neg"} />
        <span
          className={cx(
            "truncate",
            lastTest.ok ? "text-[var(--color-pos)]" : "text-[var(--color-neg)]",
          )}
        >
          {lastTest.ok
            ? `works · ${ms(lastTest.latency_ms)}`
            : `test failed${lastTest.status ? ` · ${lastTest.status}` : ""}`}
        </span>
      </span>
    );
  }

  return (
    <span className="flex min-w-0 items-center">
      <HealthBadge
        status={status.health}
        label={status.label}
        tone={status.kind === "refusal" ? status.refusal.tone : undefined}
        title={
          status.kind === "backoff"
            ? `Backoff level ${connection.backoff_level}`
            : (status.reason ?? undefined)
        }
      />
    </span>
  );
}

function AccountRow({
  connection,
  providers,
  quota,
  subscription,
  quotaLoaded,
  quotaFailed,
  quotaError,
  traffic,
  trafficLoaded,
  trafficFailed,
  isAdmin,
  selected,
  testing,
  lastTest,
  inspectHref,
  teamName,
  displayOf,
  onConfigure,
  onTest,
  onToggle,
  onRemove,
  onRetryLimits,
  onRetryTraffic,
}: {
  connection: Connection;
  providers?: ModelProvider[];
  quota?: AccountQuotaRow;
  subscription?: AccountSubscription;
  quotaLoaded: boolean;
  quotaFailed: boolean;
  quotaError?: unknown;
  traffic?: AccountTraffic24h;
  trafficLoaded: boolean;
  trafficFailed: boolean;
  isAdmin: boolean;
  selected: boolean;
  testing: boolean;
  lastTest: ConnectionTestResult | null;
  inspectHref: string;
  teamName: (id: string | null) => string | null;
  displayOf: (id: string) => string;
  onConfigure: () => void;
  onTest: (connectionId: string) => void;
  onToggle: (connection: Connection) => void;
  onRemove: (connection: Connection) => void;
  onRetryLimits: () => void;
  onRetryTraffic: () => void;
}) {
  const legacyCustom = isCustomConnection(connection);
  const providerRow = providers?.find((row) => row.id === connection.provider);
  const display = displayOf(connection.provider);
  const status = accountStatus(connection, quota, subscription, providers);
  const ownerLabel = teamName(connection.team_id) ?? "Shared";
  const lastError = connection.last_error?.trim() || null;
  const requests24h = traffic?.requests ?? 0;
  const errors24h = traffic?.errors ?? 0;
  const sentence =
    status.kind === "ready" && !trafficLoaded
      ? trafficFailed
        ? "Ready · usage totals unavailable"
        : "Ready · loading usage…"
      : accountSentence(status, traffic);

  return (
    <li
      className={cx(
        "flex flex-col gap-2 rounded-[var(--radius-input)] px-2 py-2 transition-colors hover:bg-[var(--color-row-hover)]",
        status.kind === "disabled" && "opacity-75",
        selected && "bg-[var(--color-selected)] hover:bg-[var(--color-selected)]",
      )}
    >
      <div className="flex min-w-0 items-center justify-between gap-2">
        <span className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
          <ProviderIcon
            provider={connection.provider}
            size={16}
            custom={providerRow?.custom === true}
          />
          <AccountNameLink
            connection={connection}
            display={display}
            custom={legacyCustom}
            inspectHref={inspectHref}
            status={status}
            quota={quota}
            subscription={subscription}
            quotaLoaded={quotaLoaded}
            lastTest={lastTest}
            ownerLabel={ownerLabel}
          />
          {connection.free_mode ? <Badge tone="neutral">free</Badge> : null}
          {legacyCustom ? <Badge tone="neutral">custom</Badge> : null}
          <span className="shrink-0 text-caption text-faint">
            {connection.team_id ? `${ownerLabel} team` : "Shared"}
            {trafficFailed
              ? null
              : !trafficLoaded
                ? " · usage…"
                : requests24h > 0
                  ? ` · ${compact(requests24h)} req/24h${errors24h > 0 ? ` · ${compact(errors24h)} errors` : ""}`
                  : " · idle 24h"}
          </span>
          {trafficFailed ? (
            <button
              type="button"
              onClick={onRetryTraffic}
              className="inline-flex h-6 items-center rounded-[var(--radius-input)] px-1 text-caption text-[var(--color-neg-ink)] underline underline-offset-2 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
            >
              · usage unavailable — retry
            </button>
          ) : null}
        </span>
        <span className="flex shrink-0 items-center gap-1.5">
          <StatusCell connection={connection} status={status} testing={testing} lastTest={lastTest} />
          {isAdmin ? (
            <ConnectionMenu
              connection={connection}
              display={display}
              scope={ownerLabel}
              testing={testing}
              onConfigure={onConfigure}
              onTest={() => onTest(connection.id)}
              onToggle={() => onToggle(connection)}
              onRemove={() => onRemove(connection)}
            />
          ) : null}
        </span>
      </div>

      <p className="min-w-0 text-caption text-muted [overflow-wrap:anywhere]">{sentence}</p>

      {lastError ? (
        <Link
          to={inspectHref}
          title={lastError}
          className="flex min-w-0 items-baseline gap-1.5 rounded-[var(--radius-input)] text-caption text-[var(--color-neg-ink)] underline-offset-2 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
        >
          <span aria-hidden className="shrink-0 text-[var(--color-neg)]">
            ↳
          </span>
          <span className="min-w-0 truncate font-mono">{lastError}</span>
        </Link>
      ) : null}

      <div className="grid min-w-0 gap-2.5 border-t border-rule pt-2 sm:grid-cols-2">
        <div className="min-w-0">
          <span className="mb-1 block text-caption font-medium text-ink-soft">Limits</span>
          <LimitBars
            quota={quota}
            subscription={subscription}
            quotaLoaded={quotaLoaded}
            quotaFailed={quotaFailed}
            quotaError={quotaError}
            isAdmin={isAdmin}
            onRetryLimits={onRetryLimits}
          />
          <PaceNote subscription={subscription} />
        </div>
        <dl className="grid min-w-0 grid-cols-2 gap-x-3 gap-y-1.5 text-caption">
          <div className="min-w-0">
            <dt className="text-faint">Used by</dt>
            <dd className="truncate text-fg">{connection.team_id ? `${ownerLabel} team` : "Shared"}</dd>
          </div>
          <div className="min-w-0">
            <dt className="text-faint">Priority</dt>
            <dd className="truncate text-fg tnum" title="Lower numbers are tried first; equal priorities share traffic.">
              {connection.priority}
            </dd>
          </div>
          <div className="min-w-0">
            <dt className="text-faint">Traffic share</dt>
            <dd
              className="truncate text-fg tnum"
              title="Share of traffic among accounts with equal priority. Only used by the weighted strategy."
            >
              {connection.weight}
            </dd>
          </div>
          <div className="min-w-0">
            <dt className="text-faint">Endpoint</dt>
            <dd className="truncate text-fg" title={connection.base_url_override ?? undefined}>
              {connection.base_url_override
                ? hostOf(connection.base_url_override)
                : "Provider default"}
            </dd>
          </div>
        </dl>
      </div>
    </li>
  );
}

function ProviderCard({
  group,
  expanded,
  onToggleExpanded,
  quotas,
  subscriptions,
  quotaLoaded,
  quotaFailed,
  quotaError,
  trafficById,
  trafficLoaded,
  trafficFailed,
  providers,
  oauth,
  isAdmin,
  testingId,
  testsById,
  inspectHrefFor,
  displayOf,
  teamName,
  selectedId,
  onConfigure,
  onAdd,
  onTest,
  onToggle,
  onRemove,
  onRetryLimits,
  onRetryTraffic,
}: {
  group: ProviderGroup;
  expanded: boolean;
  onToggleExpanded: () => void;
  quotas?: AccountQuotaRow[];
  subscriptions?: AccountSubscription[];
  quotaLoaded: boolean;
  quotaFailed: boolean;
  quotaError?: unknown;
  trafficById: ReadonlyMap<string, AccountTraffic24h>;
  trafficLoaded: boolean;
  trafficFailed: boolean;
  providers?: ModelProvider[];
  oauth?: OAuthProvider[];
  isAdmin: boolean;
  testingId: string | null;
  testsById: Record<string, ConnectionTestResult>;
  inspectHrefFor: (connectionId: string) => string;
  displayOf: (id: string) => string;
  teamName: (id: string | null) => string | null;
  selectedId?: string;
  onConfigure: (connection: Connection) => void;
  onAdd: (provider: string) => void;
  onTest: (connectionId: string) => void;
  onToggle: (connection: Connection) => void;
  onRemove: (connection: Connection) => void;
  onRetryLimits: () => void;
  onRetryTraffic: () => void;
}) {
  const quotaBy = useMemo(
    () => new Map((quotas ?? []).map((row) => [row.connection_id, row])),
    [quotas],
  );
  const subscriptionBy = useMemo(
    () => new Map((subscriptions ?? []).map((row) => [row.connection_id, row])),
    [subscriptions],
  );
  const providerId = group.provider ?? group.connections[0]?.provider ?? "";
  const providerRow = providers?.find((row) => row.id === providerId);
  const legacyCustom = group.legacyCustom;
  const sentence = providerSentence(group, isAdmin);
  const accounts = group.connections.length;
  const primary = group.connections.find((account) => account.is_active) ?? group.connections[0];
  const addable = providerOptions(
    providers?.find((row) => row.id === providerId),
    oauth?.find((row) => row.id === providerId),
  );
  const addLabel = addable[0]?.kind === "oauth" ? "Add account" : "Add API key";
  const addTitle =
    addable.length === 0
      ? "This provider is not listed in this build's catalogue."
      : addable[0]!.kind === "oauth"
        ? `Sign in to another ${addable[0]!.display} account.`
        : `Add another ${addable[0]!.display} API key.`;
  const iconBase = group.connections.find((c) => c.base_url_override)?.base_url_override;
  const plan =
    group.subscription !== null || group.connections.some((c) => subscriptionBy.has(c.id))
      ? "SUBSCRIPTION"
      : group.connections.some((c) => c.free_mode)
        ? "FREE"
        : "PER 1M";
  const planClass =
    plan === "SUBSCRIPTION"
      ? "bg-bgw-primary-soft text-bgw-primary"
      : plan === "FREE"
        ? "bg-bgw-sage-soft text-bgw-sage"
        : "bg-bgw-subtle text-bgw-ink";
  const tightest = group.connections
    .map((c) => worstQuotaBar(quotaBy.get(c.id), subscriptionBy.get(c.id)))
    .filter((bar): bar is QuotaBar => bar !== null)
    .reduce<QuotaBar | null>(
      (worst, bar) => (worst === null || bar.percent > worst.percent ? bar : worst),
      null,
    );
  const requests = group.connections.reduce(
    (sum, c) => sum + (trafficById.get(c.id)?.requests ?? 0),
    0,
  );
  const rate = providerRow?.usd_rate;
  const rateText =
    rate === undefined || rate === null
      ? "Pass-through"
      : rate === 0
        ? "Free"
        : `${providerRow?.currency ?? "USD"} ${rate}/1M`;
  const resetText = tightest ? resetsIn(tightest.resets_at) : null;

  return (
    <li className="flex flex-col rounded-2xl border border-bgw-border bg-bgw-surface transition-colors hover:border-bgw-strong">
      <div className="flex flex-1 flex-col justify-between gap-3 p-5">
        <div className="flex items-start justify-between gap-2">
          <div className="flex min-w-0 items-start gap-2">
            <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-bgw-elevated">
              <ProviderIcon
                provider={group.provider ?? "custom"}
                size={20}
                custom={group.custom}
                baseUrl={legacyCustom ? iconBase : undefined}
              />
            </span>
            <div className="min-w-0">
              <div className="flex min-w-0 flex-wrap items-center gap-2">
                <Link
                  to={`/models?provider=${encodeURIComponent(providerId)}`}
                  className="min-w-0 truncate text-sm font-bold text-bgw-ink underline-offset-2 hover:text-bgw-primary hover:underline focus-visible:text-bgw-primary focus-visible:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                  title="Models this provider serves"
                >
                  {group.label}
                </Link>
                {group.code ? (
                  <span
                    className="shrink-0 rounded bg-bgw-subtle px-1.5 py-0.5 font-mono text-[10px] text-bgw-muted"
                    title="Shorthand used in model references"
                  >
                    {group.code}
                  </span>
                ) : null}
                {legacyCustom ? (
                  <Badge
                    tone="neutral"
                    title="An older account pointed at its own URL; convert it to a named provider."
                  >
                    custom endpoint
                  </Badge>
                ) : null}
                {group.custom ? (
                  <Badge tone="neutral" title="Operator-defined provider">
                    custom
                  </Badge>
                ) : null}
              </div>
              <button
                type="button"
                aria-expanded={expanded}
                aria-controls={`accounts-${group.key}`}
                onClick={onToggleExpanded}
                title={expanded ? "Hide accounts" : "Show accounts"}
                className={cx(
                  "mt-0.5 flex min-w-0 items-center gap-1.5 text-left text-xs font-medium transition-colors hover:text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
                  SENTENCE_TEXT[sentence.tone],
                )}
              >
                <Dot tone={STATE_DOT[group.state]} />
                <span className="min-w-0 [overflow-wrap:anywhere]">{sentence.text}</span>
                <CaretDown
                  size={11}
                  aria-hidden
                  className={cx(
                    "shrink-0 opacity-70 transition-transform",
                    expanded && "rotate-180",
                  )}
                />
              </button>
              {group.custom && providerRow?.dialect ? (
                <span className="mt-0.5 block text-[11px] text-bgw-muted">
                  {protocolLabel(providerRow.dialect)}
                </span>
              ) : null}
            </div>
          </div>
          <span
            className={cx(
              "shrink-0 rounded px-2 py-0.5 font-mono text-[10px] font-semibold",
              planClass,
            )}
          >
            {plan}
          </span>
        </div>

        <div className="rounded-xl border border-bgw-border bg-bgw-elevated p-3">
          {tightest ? (
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between gap-2 font-mono text-xs tabular-nums">
                <span className="min-w-0 truncate text-bgw-muted">{tightest.label}</span>
                <span className="shrink-0 font-semibold text-bgw-ink">
                  {Math.round(tightest.percent)}% used
                </span>
              </div>
              <Meter
                percent={tightest.percent}
                label={`${tightest.label}, ${Math.round(tightest.percent)}% used`}
              />
              {resetText ? (
                <span className="text-[11px] text-bgw-muted">{resetText}</span>
              ) : null}
            </div>
          ) : (
            <div className="grid grid-cols-2 gap-2 font-mono text-xs tabular-nums">
              <div className="min-w-0">
                <div className="text-[10px] uppercase text-bgw-muted">24h requests</div>
                <div className="mt-0.5 truncate font-bold text-bgw-ink">
                  {trafficLoaded ? compact(requests) : "—"}
                </div>
              </div>
              {plan === "SUBSCRIPTION" ? (
                <div className="min-w-0">
                  <div className="text-[10px] uppercase text-bgw-muted">Accounts</div>
                  <div className="mt-0.5 font-bold text-bgw-ink">{accounts}</div>
                </div>
              ) : (
                <div className="min-w-0">
                  <div className="text-[10px] uppercase text-bgw-muted">Rate</div>
                  <div className="mt-0.5 truncate font-bold text-bgw-ink" title={rateText}>
                    {rateText}
                  </div>
                </div>
              )}
            </div>
          )}
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-bgw-border pt-3 text-xs">
          <span className="flex items-center gap-2">
            {isAdmin && primary ? (
              <Button variant="secondary" size="sm" onClick={() => onConfigure(primary)}>
                Configure
              </Button>
            ) : null}
            <Link
              to={`/usage?provider=${encodeURIComponent(providerId)}`}
              className="font-medium text-bgw-primary underline-offset-2 hover:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
            >
              Usage
            </Link>
          </span>
          {isAdmin ? (
            <Button
              variant="quiet"
              size="sm"
              onClick={() => onAdd(providerId)}
              disabled={addable.length === 0}
              title={addTitle}
            >
              <span className="flex items-center gap-1">
                <Plus size={13} aria-hidden />
                {addLabel}
              </span>
            </Button>
          ) : null}
        </div>
      </div>

      {expanded ? (
        <ul
          id={`accounts-${group.key}`}
          className="flex flex-col divide-y divide-bgw-border border-t border-bgw-border px-1.5 py-1.5"
        >
          {group.connections.map((connection) => (
            <AccountRow
              key={connection.id}
              connection={connection}
              providers={providers}
              quota={quotaBy.get(connection.id)}
              subscription={subscriptionBy.get(connection.id)}
              quotaLoaded={quotaLoaded}
              quotaFailed={quotaFailed}
              quotaError={quotaError}
              traffic={trafficById.get(connection.id)}
              trafficLoaded={trafficLoaded}
              trafficFailed={trafficFailed}
              isAdmin={isAdmin}
              selected={selectedId === connection.id}
              testing={testingId === connection.id}
              lastTest={testsById[connection.id] ?? null}
              inspectHref={inspectHrefFor(connection.id)}
              teamName={teamName}
              displayOf={displayOf}
              onConfigure={() => onConfigure(connection)}
              onTest={onTest}
              onToggle={onToggle}
              onRemove={onRemove}
              onRetryLimits={onRetryLimits}
              onRetryTraffic={onRetryTraffic}
            />
          ))}
        </ul>
      ) : null}
    </li>
  );
}

const STATE_DOT: Record<ProviderGroup["state"], "pos" | "warn" | "neg" | "muted"> = {
  healthy: "pos",
  degraded: "warn",
  down: "neg",
  disabled: "muted",
};

const SENTENCE_TEXT: Record<"pos" | "info" | "warn" | "neg" | "muted", string> = {
  pos: "text-bgw-sage",
  info: "text-muted",
  warn: "text-[var(--color-warn-ink)]",
  neg: "text-[var(--color-neg-ink)]",
  muted: "text-faint",
};

function InventorySkeleton() {
  return (
    <div
      aria-busy="true"
      className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3"
    >
      <span className="sr-only">Loading providers…</span>
      {Array.from({ length: 3 }, (_, index) => (
        <div
          key={index}
          aria-hidden="true"
          className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-surface p-5"
        >
          <div className="flex items-center gap-2">
            <span className="h-8 w-8 shrink-0 animate-pulse rounded-lg bg-bgw-subtle" />
            <span className="flex min-w-0 flex-1 flex-col gap-1.5">
              <span className="h-3 w-32 max-w-full animate-pulse rounded bg-bgw-subtle" />
              <span className="h-2.5 w-48 max-w-full animate-pulse rounded bg-bgw-subtle" />
            </span>
          </div>
          <span className="h-16 w-full animate-pulse rounded-xl bg-bgw-elevated" />
          <span className="h-7 w-full animate-pulse rounded-lg bg-bgw-elevated" />
        </div>
      ))}
    </div>
  );
}

const PAGE_SIZES = [10, 25, 50, 100];
const DEFAULT_PAGE_SIZE = 10;

export function ProviderInventory({
  groups,
  filter,
  onFilterChange,
  quotas,
  subscriptions,
  quotaLoaded,
  quotaFailed,
  quotaError,
  trafficById,
  trafficLoaded,
  trafficFailed,
  providers,
  oauth,
  isAdmin,
  testingId,
  testsById,
  inspectHrefFor,
  displayOf,
  teamName,
  selectedId,
  loading,
  onConfigure,
  onAdd,
  onTest,
  onToggle,
  onRemove,
  onRetryLimits,
  onRetryTraffic,
}: {
  groups: ProviderGroup[];
  filter: ProviderFilter;
  onFilterChange: (next: ProviderFilter) => void;
  quotas?: AccountQuotaRow[];
  subscriptions?: AccountSubscription[];
  quotaLoaded: boolean;
  quotaFailed: boolean;
  quotaError?: unknown;
  trafficById: ReadonlyMap<string, AccountTraffic24h>;
  trafficLoaded: boolean;
  trafficFailed: boolean;
  providers?: ModelProvider[];
  oauth?: OAuthProvider[];
  isAdmin: boolean;
  testingId: string | null;
  testsById: Record<string, ConnectionTestResult>;
  inspectHrefFor: (connectionId: string) => string;
  displayOf: (id: string) => string;
  teamName: (id: string | null) => string | null;
  selectedId?: string;
  loading: boolean;
  onConfigure: (connection: Connection) => void;
  onAdd: (provider: string) => void;
  onTest: (connectionId: string) => void;
  onToggle: (connection: Connection) => void;
  onRemove: (connection: Connection) => void;
  onRetryLimits: () => void;
  onRetryTraffic: () => void;
}) {
  const [page, setPage] = useState(1);
  const [size, setSize] = useState(DEFAULT_PAGE_SIZE);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const wide = useMedia("(min-width: 1280px)");
  const medium = useMedia("(min-width: 768px)");
  const columnCount = wide ? 3 : medium ? 2 : 1;
  const lastPage = Math.max(1, Math.ceil(groups.length / size));
  const current = Math.min(page, lastPage);
  const visible = groups.slice((current - 1) * size, current * size);
  const columns = Array.from({ length: columnCount }, (_, column) =>
    visible.filter((_, index) => index % columnCount === column),
  );
  const previousTotal = useRef(groups.length);

  useEffect(() => {
    if (groups.length < previousTotal.current) setPage(1);
    previousTotal.current = groups.length;
  }, [groups.length]);
  useEffect(() => {
    setPage(1);
  }, [size, filter]);

  useEffect(() => {
    if (!selectedId) return;
    const group = groups.find((row) => row.connections.some((c) => c.id === selectedId));
    if (!group) return;
    setExpanded((prev) => (prev.has(group.key) ? prev : new Set(prev).add(group.key)));
  }, [selectedId, groups]);

  const toggleExpanded = (key: string) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });

  const emptyCopy =
    filter === "healthy"
      ? "No provider is fully healthy right now."
      : filter === "attention"
        ? "Nothing needs attention — every provider is routing."
        : filter === "disabled"
          ? "No provider is turned off."
          : "No providers match.";

  return (
    <div id="providers-connected" className="flex flex-col gap-3">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h2 className="text-sm font-semibold text-bgw-ink">
          Providers
          {!loading ? (
            <span className="ml-2 font-mono text-[11px] font-normal text-bgw-muted tnum">
              {groups.length} shown
            </span>
          ) : null}
        </h2>
        {filter !== "connected" ? (
          <button
            type="button"
            onClick={() => onFilterChange("connected")}
            className="text-[11px] font-medium text-bgw-primary underline-offset-2 hover:underline"
          >
            Showing {filter} — clear filter
          </button>
        ) : null}
      </div>

      {loading ? (
        <InventorySkeleton />
      ) : groups.length === 0 ? (
        <div className="flex flex-col items-center gap-2 rounded-2xl border border-bgw-border bg-bgw-surface px-4 py-10 text-center">
          <p className="text-small text-muted">{emptyCopy}</p>
          {filter !== "connected" ? (
            <Button variant="quiet" size="sm" onClick={() => onFilterChange("connected")}>
              Show all providers
            </Button>
          ) : null}
        </div>
      ) : (
        <>
          <div
            role="group"
            aria-label="Provider accounts"
            className="grid grid-cols-1 items-start gap-4 md:grid-cols-2 xl:grid-cols-3"
          >
            {columns.map((column, columnIndex) => (
              <ul key={columnIndex} className="flex min-w-0 flex-col gap-4">
                {column.map((group) => (
                  <ProviderCard
                    key={group.key}
                    group={group}
                    expanded={expanded.has(group.key)}
                    onToggleExpanded={() => toggleExpanded(group.key)}
                    quotas={quotas}
                    subscriptions={subscriptions}
                    quotaLoaded={quotaLoaded}
                    quotaFailed={quotaFailed}
                    quotaError={quotaError}
                    trafficById={trafficById}
                    trafficLoaded={trafficLoaded}
                    trafficFailed={trafficFailed}
                    providers={providers}
                    oauth={oauth}
                    isAdmin={isAdmin}
                    testingId={testingId}
                    testsById={testsById}
                    inspectHrefFor={inspectHrefFor}
                    displayOf={displayOf}
                    teamName={teamName}
                    selectedId={selectedId}
                    onConfigure={onConfigure}
                    onAdd={onAdd}
                    onTest={onTest}
                    onToggle={onToggle}
                    onRemove={onRemove}
                    onRetryLimits={onRetryLimits}
                    onRetryTraffic={onRetryTraffic}
                  />
                ))}
              </ul>
            ))}
          </div>
          {groups.length > size ? (
            <div className="rounded-2xl border border-bgw-border bg-bgw-surface">
              <PaginationBar
                pagination={{
                  page: current,
                  size,
                  total: groups.length,
                  sizes: PAGE_SIZES,
                  label: "providers",
                  onPage: setPage,
                  onSize: setSize,
                }}
              />
            </div>
          ) : null}
        </>
      )}
    </div>
  );
}
