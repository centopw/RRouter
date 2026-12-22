export const ADMIN_REQUIRED_NOTICE = "That page needs an administrator.";

export type AdminRequiredState = { adminRequired: true };

export const adminRequiredState: AdminRequiredState = Object.freeze({ adminRequired: true });

export function isAdminRequiredState(state: unknown): boolean {
  return (
    typeof state === "object" &&
    state !== null &&
    (state as { adminRequired?: unknown }).adminRequired === true
  );
}

export function AdminRequiredNotice({ onDismiss }: { onDismiss: () => void }) {
  return (
    <div
      role="status"
      className="mb-4 flex flex-wrap items-center justify-between gap-x-4 gap-y-2 rounded-[var(--radius-card)] border border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] px-4 py-3 text-body text-[var(--color-warn-ink)]"
    >
      <span>{ADMIN_REQUIRED_NOTICE}</span>
      <button
        type="button"
        onClick={onDismiss}
        className="shrink-0 rounded-[var(--radius-input)] border border-[var(--color-warn-line)] bg-surface px-2.5 py-1 text-small font-semibold text-fg transition-colors hover:border-[var(--color-warn)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
      >
        Dismiss
      </button>
    </div>
  );
}
