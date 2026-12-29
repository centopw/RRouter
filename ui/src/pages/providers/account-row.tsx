import { useRef, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { Link } from "react-router-dom";
import * as Popover from "@radix-ui/react-popover";
import { DotsThree } from "@phosphor-icons/react";
import { HealthBadge } from "../../components/molecules/HealthBadge";
import { Dot, ErrorNote, Meter, barText, cx } from "../../components/ui";
import {
  type AccountQuotaRow,
  type AccountSubscription,
  type Connection,
  type ModelProvider,
} from "../../lib/api";
import { ms } from "../../lib/format";
import { refusalView } from "../../lib/refusal";
import { accountRisk } from "../usage/pace";
import { quotaBars, resetsIn } from "../usage/quota";
import { AccountNameLink } from "./account-preview";
import { connectionLabel, derivedIdentifiers, isCustomConnection } from "../../lib/connection-label";
import {
  accountSentence,
  accountStatus,
  hostOf,
  protocolLabel,
  subscriptionUnavailableText,
  type AccountStatus,
  type AccountTraffic24h,
  type ConnectionTestResult,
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
    "flex h-8 max-sm:h-11 items-center rounded-[var(--radius-input)] px-2 text-left text-small text-fg hover:bg-surface-3 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-[var(--color-focus-ring)]";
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
          className="flex h-8 w-8 max-sm:size-11 shrink-0 items-center justify-center rounded-full text-muted transition-colors hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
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
    <p className="mt-1.5 text-small text-warn">
      At this pace,{" "}
      {alarming
        .map((entry) => `${entry.window.label} ${entry.pace.state === "exhausted" ? "is already used up" : "runs out before it resets"}`)
        .join("; ")}
      .
    </p>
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

export type AccountListContext = {
  providers?: ModelProvider[];
  quotaById: ReadonlyMap<string, AccountQuotaRow>;
  subscriptionById: ReadonlyMap<string, AccountSubscription>;
  quotaLoaded: boolean;
  quotaFailed: boolean;
  quotaError?: unknown;
  trafficById: ReadonlyMap<string, AccountTraffic24h>;
  trafficLoaded: boolean;
  isAdmin: boolean;
  selectedId?: string;
  testingId: string | null;
  testsById: Record<string, ConnectionTestResult>;
  inspectHrefFor: (connectionId: string) => string;
  teamName: (id: string | null) => string | null;
  displayOf: (id: string) => string;
  onConfigure: (connection: Connection) => void;
  onTest: (connectionId: string) => void;
  onToggle: (connection: Connection) => void;
  onRemove: (connection: Connection) => void;
  onRetryLimits: () => void;
};

export function AccountRow({ connection, context }: { connection: Connection; context: AccountListContext }) {
  const legacyCustom = isCustomConnection(connection);
  const display = context.displayOf(connection.provider);
  const quota = context.quotaById.get(connection.id);
  const subscription = context.subscriptionById.get(connection.id);
  const status = accountStatus(connection, quota, subscription, context.providers);
  const testing = context.testingId === connection.id;
  const lastTest = context.testsById[connection.id] ?? null;
  const inspectHref = context.inspectHrefFor(connection.id);
  const ownerLabel = context.teamName(connection.team_id) ?? "Shared";
  const lastError = connection.last_error?.trim() || null;
  const sentence =
    status.kind === "ready" && !context.trafficLoaded
      ? "Usage not loaded yet"
      : accountSentence(status, context.trafficById.get(connection.id)).replace(/^Ready · /, "");

  return (
    <li
      className={cx(
        "grid gap-x-6 gap-y-3 rounded-xl bg-surface-2 p-4 md:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)_auto] md:items-center",
        context.selectedId === connection.id && "bg-selected",
      )}
    >
      <div className="min-w-0">
        <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
          <AccountNameLink
            connection={connection}
            display={display}
            custom={legacyCustom}
            inspectHref={inspectHref}
            status={status}
            quota={quota}
            subscription={subscription}
            quotaLoaded={context.quotaLoaded}
            lastTest={lastTest}
            ownerLabel={ownerLabel}
          />
          <StatusCell connection={connection} status={status} testing={testing} lastTest={lastTest} />
        </div>
        <p className="mt-0.5 text-small text-muted [overflow-wrap:anywhere]">{sentence}</p>
        <p className="mt-0.5 text-small text-muted">
          {[
            connection.team_id ? `${ownerLabel} team` : "Shared",
            `priority ${connection.priority}`,
            `weight ${connection.weight}`,
            connection.free_mode ? "free mode" : null,
            connection.base_url_override ? hostOf(connection.base_url_override) : null,
          ]
            .filter(Boolean)
            .join(" · ")}
        </p>
        {lastError ? (
          <Link to={inspectHref} title={lastError} className="mt-1 block truncate text-small text-neg hover:underline">
            {lastError}
          </Link>
        ) : null}
      </div>
      <div className="min-w-0">
        <LimitBars
          quota={quota}
          subscription={subscription}
          quotaLoaded={context.quotaLoaded}
          quotaFailed={context.quotaFailed}
          quotaError={context.quotaError}
          isAdmin={context.isAdmin}
          onRetryLimits={context.onRetryLimits}
        />
        <PaceNote subscription={subscription} />
      </div>
      {context.isAdmin ? (
        <ConnectionMenu
          connection={connection}
          display={display}
          scope={ownerLabel}
          testing={testing}
          onConfigure={() => context.onConfigure(connection)}
          onTest={() => context.onTest(connection.id)}
          onToggle={() => context.onToggle(connection)}
          onRemove={() => context.onRemove(connection)}
        />
      ) : null}
    </li>
  );
}
