import { useCallback, useEffect, useLayoutEffect, useRef } from "react";

export type DialogFocusOptions = {
  open?: boolean;
  restore?: boolean;
};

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

  useEffect(() => clearPendingRestore, [clearPendingRestore]);

  const remember = useCallback(() => {
    const active = document.activeElement;
    opener.current = active instanceof HTMLElement && active !== document.body ? active : null;
  }, []);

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
      if (!opener.current?.isConnected) remember();
    },
    onCloseAutoFocus(event: Event) {
      const target = opener.current;
      opener.current = null;
      if (!restore || !target?.isConnected) return;
      event.preventDefault();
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
