import type { ReactNode } from "react";
import { CaretDown } from "@phosphor-icons/react";
import { Button, Dot, cx } from "../../components/ui";

export type FindingItem = {
  id: string;
  title: string;
  warn: boolean;
  body: ReactNode;
  action?: ReactNode;
  fingerprint?: string;
};

export function FindingList({ active, dismissed, empty, pendingFingerprint, canDismiss, onToggleDismiss }: {
  active: FindingItem[];
  dismissed: FindingItem[];
  empty: string;
  pendingFingerprint: string | null;
  canDismiss: boolean;
  onToggleDismiss: (fingerprint: string, nextDismissed: boolean) => void;
}) {
  const row = (item: FindingItem, isDismissed: boolean) => {
    const { fingerprint } = item;
    const busy = fingerprint !== undefined && pendingFingerprint === fingerprint;
    return (
      <li key={item.id} className={cx("flex flex-wrap items-start gap-x-4 gap-y-2", isDismissed && "text-muted")}>
        <div className="flex min-w-0 flex-1 basis-[280px] items-start gap-3">
          <Dot tone={isDismissed ? "muted" : item.warn ? "warn" : "info"} className="mt-[7px] shrink-0" />
          <div className="min-w-0">
            <p className="text-body font-medium">{item.title}</p>
            <div className="mt-0.5 max-w-[72ch] text-small text-muted text-pretty">{item.body}</div>
            {item.action}
          </div>
        </div>
        {canDismiss && fingerprint !== undefined ? (
          <Button
            variant="secondary"
            loading={busy}
            pendingLabel={isDismissed ? "Restoring…" : "Dismissing…"}
            ariaLabel={isDismissed ? `Restore ${item.title}` : `Dismiss ${item.title}`}
            onClick={() => onToggleDismiss(fingerprint, !isDismissed)}
          >
            {isDismissed ? "Restore" : "Dismiss"}
          </Button>
        ) : null}
      </li>
    );
  };

  return (
    <>
      {active.length > 0 ? (
        <ul className="grid grid-cols-1 gap-5">{active.map((item) => row(item, false))}</ul>
      ) : (
        <p className="text-body text-muted">{dismissed.length > 0 ? "You dismissed everything found here." : empty}</p>
      )}
      {dismissed.length > 0 ? (
        <details className="group mt-5">
          <summary className="flex w-fit cursor-pointer list-none items-center gap-2 rounded-md text-small font-medium text-muted hover:text-fg">
            <CaretDown size={14} aria-hidden className="transition-transform group-open:rotate-180" />
            {dismissed.length} dismissed
          </summary>
          <ul className="mt-4 grid grid-cols-1 gap-5">{dismissed.map((item) => row(item, true))}</ul>
        </details>
      ) : null}
    </>
  );
}
