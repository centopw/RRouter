import { HoverPreview } from "../../components/hover-preview";
import { HealthBadge } from "../../components/molecules/HealthBadge";
import { Dot, cx } from "../../components/ui";
import type { AccountQuotaRow, AccountSubscription, Connection } from "../../lib/api";
import { ms } from "../../lib/format";
import { paceSentence } from "../usage/headline";
import { accountRisk } from "../usage/pace";
import { QuotaCell as UsageQuotaCell, quotaBars } from "../usage/quota";
import { derivedIdentifiers } from "../../lib/connection-label";
import {
  hostOf,
  type AccountStatus,
  type ConnectionTestResult,
} from "./types";

export function AccountNameLink({
  connection,
  display,
  custom,
  inspectHref,
  status,
  quota,
  subscription,
  quotaLoaded,
  lastTest,
  ownerLabel,
}: {
  connection: Connection;
  display: string;
  custom: boolean;
  inspectHref: string;
  status: AccountStatus;
  quota?: AccountQuotaRow;
  subscription?: AccountSubscription;
  quotaLoaded: boolean;
  lastTest: ConnectionTestResult | null;
  ownerLabel: string;
}) {
  const derived = derivedIdentifiers(connection, display).filter(
    (part) => part.text !== `${display} (OAuth)`,
  );
  const host = connection.base_url_override ? hostOf(connection.base_url_override) : null;
  const name = custom ? null : connection.name;
  const primary = name ?? host ?? derived[0]?.text ?? null;

  const hasLimits =
    quotaBars(quota, subscription).length > 0 || Boolean(subscription?.error) || quotaLoaded;
  const now = Date.now();
  const risk = subscription ? accountRisk(subscription, now) : null;
  const alarmingPace =
    risk && risk.worst.pace.state === "on_pace_to_hit"
      ? paceSentence(risk.worst.pace, now)
      : null;

  const showLastErrorSeparately =
    Boolean(connection.last_error) && connection.last_error !== status.reason;

  const content = (
    <>
      <div className="flex items-start justify-between gap-2">
        <span className="min-w-0 truncate font-medium text-fg">
          {primary ?? "Unnamed account"}
        </span>
        <span className="flex shrink-0 items-center">
          <HealthBadge
            status={status.health}
            label={status.label}
            tone={status.kind === "refusal" ? status.refusal.tone : undefined}
          />
        </span>
      </div>

      {status.kind === "refusal" ? (
        <div className="flex flex-col gap-1 text-caption leading-relaxed">
          <p className="font-medium text-fg">{status.refusal.title}</p>
          <p className="text-muted">{status.refusal.description}</p>
        </div>
      ) : status.reason ? (
        <p className="text-caption leading-relaxed text-muted">{status.reason}</p>
      ) : null}

      {showLastErrorSeparately ? (
        <p className="line-clamp-3 break-words rounded border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-2 py-1.5 font-mono text-caption text-[var(--color-neg-ink)]">
          {connection.last_error}
        </p>
      ) : null}

      {hasLimits ? (
        <div className="flex flex-col gap-1.5 border-t border-rule pt-2.5">
          <UsageQuotaCell
            quota={quota}
            subscription={subscription}
            loaded={quotaLoaded}
          />
          {alarmingPace ? (
            <p className="text-caption text-[var(--color-warn)] tnum">{alarmingPace}</p>
          ) : null}
        </div>
      ) : (
        <div className="border-t border-rule pt-2.5 text-caption text-faint">
          Limits —
        </div>
      )}

      {lastTest ? (
        <div className="flex items-center gap-1.5 border-t border-rule pt-2.5 text-caption tnum">
          <Dot tone={lastTest.ok ? "pos" : "neg"} />
          <span
            className={cx(
              "min-w-0 truncate",
              lastTest.ok ? "text-[var(--color-pos)]" : "text-[var(--color-neg)]",
            )}
          >
            {lastTest.ok
              ? `Last test: works · ${ms(lastTest.latency_ms)}`
              : `Last test: failed${lastTest.status ? ` · ${lastTest.status}` : ""}${lastTest.error ? ` · ${lastTest.error}` : ""}`}
          </span>
        </div>
      ) : null}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-rule pt-2 text-caption text-faint tnum">
        <span>{ownerLabel}</span>
        <span>priority p{connection.priority}</span>
      </div>
    </>
  );

  return (
    <HoverPreview
      to={inspectHref}
      linkClassName={cx(
        "block min-w-0 truncate rounded-[var(--radius-input)] underline-offset-2 hover:text-[var(--color-accent-text)] hover:underline focus-visible:text-[var(--color-accent-text)] focus-visible:underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]",
        name ? "font-medium text-fg" : "text-ink-soft",
      )}
      contentClassName="gap-3"
      content={content}
    >
      {primary ?? <span className="text-faint">unnamed</span>}
    </HoverPreview>
  );
}
