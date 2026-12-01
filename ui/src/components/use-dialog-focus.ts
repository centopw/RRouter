import { useCallback, useEffect, useLayoutEffect, useRef } from "react";

export type DialogFocusOptions = {
  /**
   * Controlled open flag. Passing it lets the hook remember the opener at the commit
   * that opens the panel — before Radix mounts the portal and moves focus inside.
   */
  open?: boolean;
  /**
   * Return focus to the opener on close. Defaults to `true` and is deliberately
   * independent of Radix's `modal`: a non-modal inspector still owns a focus stop.
   */
  restore?: boolean;
};

/**
 * The focus contract for a portalled dialog: remember whatever was focused when it
 * opened, and put focus back there when it closes, whether the close came from Escape,
 * a close button, or the whole dialog being unmounted by its parent.
 *
 * Call it as `useDialogFocus()`, `useDialogFocus({ open, restore })` or
 * `useDialogFocus(false)` (legacy: restore off).
 */
export function useDialogFocus(options: DialogFocusOptions | boolean = true) {
  const { open, restore = true } = typeof options === "boolean" ? { open: undefined, restore: options } : options;
  const opener = useRef<HTMLElement | null>(null);
  const opened = useRef(false);
  const timer = useRef<number | null>(null);

  const clearPendingRestore = useCallback(() => {
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
  }, []);

  // A deferred restore outlives the close that scheduled it, but not the drawer: if this
  // component unmounts first (a route change closed it), the timer would focus a row on the
  // page the reader just left. Drop it with the hook.
  useEffect(() => clearPendingRestore, [clearPendingRestore]);

  const remember = useCallback(() => {
    const active = document.activeElement;
    opener.current = active instanceof HTMLElement && active !== document.body ? active : null;
  }, []);

  // Runs in the same commit that opens the panel but before Radix's passive autofocus
  // effect, so `document.activeElement` is still the row, button or link that opened it.
  useLayoutEffect(() => {
    if (open === undefined) return;
    if (!open) {
      opened.current = false;
      return;
    }
    if (opened.current) return;
    opened.current = true;
    remember();
  }, [open, remember]);

  return {
    onOpenAutoFocus() {
      // Fallback for dialogs that stay mounted while closed (no `open` prop): capture
      // at the real open, but never replace an opener captured before the portal existed.
      if (!opener.current?.isConnected) remember();
    },
    onCloseAutoFocus(event: Event) {
      const target = opener.current;
      opener.current = null;
      if (!restore || !target?.isConnected) return;
      event.preventDefault();
      // Radix unmounts the portal during this turn; focus on the next task so the
      // removal cannot drop it to <body> again, and so a dialog opening in its place wins.
      if (timer.current !== null) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        timer.current = null;
        if (!target.isConnected) return;
        const active = document.activeElement;
        if (
          active instanceof HTMLElement &&
          active !== document.body &&
          active.closest('[role="dialog"], [role="alertdialog"]')
        ) {
          return;
        }
        target.focus({ preventScroll: true });
      }, 0);
    },
  };
}
