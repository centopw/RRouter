import { useDialogFocus } from "../use-dialog-focus";
import { useEffect, useState, type ReactNode } from "react";
import { cx } from "../../lib/cx";
import { X } from "@phosphor-icons/react";
import * as Dialog from "@radix-ui/react-dialog";
import { Heading } from "../atoms/Heading";
import { IconButton } from "../atoms/IconButton";
import { Text } from "../atoms/Text";
import { ConfirmDialog } from "./ConfirmDialog";

export type ModalWidth = "sm" | "md" | "lg" | "xl" | "2xl";

export type ModalFooterApi = {
  requestClose: () => void;
  dirty: boolean;
};


const DIALOG_WIDTHS: Record<ModalWidth, string> = {
  sm: "max-w-[420px]",
  md: "max-w-[560px]",
  lg: "max-w-[720px]",
  xl: "max-w-[900px]",
  "2xl": "max-w-[1060px]",
};

const DRAWER_WIDTHS: Record<ModalWidth, string> = {
  sm: "max-w-[400px]",
  md: "max-w-[520px]",
  lg: "max-w-[700px]",
  xl: "max-w-[880px]",
  "2xl": "max-w-[1040px]",
};

export function Modal({
  title,
  open,
  onClose,
  children,
  subHeader,
  footer,
  width = "md",
  description,
  headerNav,
  headerActions,
  variant = "drawer",
  modal = true,
  restoreFocus = true,
  dirty = false,
  onEscapeKeyDown,
  bodyClassName,
  titleClassName,
}: {
  title: string;
  open: boolean;
  onClose: () => void;
  children: ReactNode;
  subHeader?: ReactNode;
  footer?: ReactNode | ((api: ModalFooterApi) => ReactNode);
  width?: ModalWidth;
  description?: ReactNode;
  headerNav?: ReactNode;
  headerActions?: ReactNode;
  variant?: "drawer" | "dialog";
  modal?: boolean;
  restoreFocus?: boolean;
  dirty?: boolean;
  onEscapeKeyDown?: (event: KeyboardEvent) => void;
  bodyClassName?: string;
  titleClassName?: string;
}) {
  const [confirmingDiscard, setConfirmingDiscard] = useState(false);
  useEffect(() => {
    if (!open || !dirty) setConfirmingDiscard(false);
  }, [open, dirty]);

  const focus = useDialogFocus({ open, restore: restoreFocus });
  const drawer = variant === "drawer";

  const requestClose = () => {
    if (dirty) {
      setConfirmingDiscard(true);
      return;
    }
    onClose();
  };

  return (
    <>
      <Dialog.Root
        open={open}
        modal={modal}
        onOpenChange={(next) => {
          if (!next) requestClose();
        }}
      >
        <Dialog.Portal>
          {modal ? (
            <Dialog.Overlay
              className={cx(
                "fixed inset-0 z-[var(--z-modal)]",
                drawer ? "bg-[var(--color-scrim-drawer)]" : "bg-[var(--color-scrim-modal)]",
              )}
            />
          ) : null}
          <Dialog.Content
            {...focus}
            onEscapeKeyDown={(event) => {
              onEscapeKeyDown?.(event);
              if (event.defaultPrevented) return;
              if (dirty) {
                event.preventDefault();
                setConfirmingDiscard(true);
              }
            }}
            onInteractOutside={(event) => {
              if (!modal) {
                event.preventDefault();
                return;
              }
              if (dirty) {
                event.preventDefault();
                setConfirmingDiscard(true);
              }
            }}
            className={cx(
              "fixed z-[var(--z-modal)] flex flex-col overflow-hidden border bg-surface shadow-[var(--shadow-modal)] focus:outline-none",
              drawer
                ? cx("drawer-panel inset-y-0 right-0 h-dvh w-full border-l border-line", DRAWER_WIDTHS[width])
                : cx(
                    "dialog-panel w-[calc(100%-2rem)] left-1/2 top-1/2 max-h-[calc(100dvh-2rem)] -translate-x-1/2 -translate-y-1/2 rounded-[var(--radius-overlay)] border-line",
                    DIALOG_WIDTHS[width],
                  ),
            )}
          >
            <header
              className={cx(
                "grid items-start gap-x-3 gap-y-1 border-b border-line px-5 py-4 min-[560px]:px-6",
                headerNav && headerActions
                  ? "grid-cols-[minmax(0,1fr)_auto_auto] min-[820px]:grid-cols-[minmax(0,1fr)_auto_auto_auto]"
                  : headerNav || headerActions
                    ? "grid-cols-[minmax(0,1fr)_auto_auto]"
                    : "grid-cols-[minmax(0,1fr)_auto]",
              )}
            >
              <div className="col-start-1 row-start-1 min-w-0">
                <Dialog.Title asChild>
                  <Heading level={2} className={cx("leading-tight", titleClassName)}>
                    {title}
                  </Heading>
                </Dialog.Title>
                {description ? null : <Dialog.Description className="sr-only">{title}</Dialog.Description>}
              </div>
              {description ? (
                <Dialog.Description asChild>
                  <Text
                    as="p"
                    tone="muted"
                    className={cx(
                      "row-start-2 min-w-0 leading-relaxed",
                      headerNav || headerActions ? "col-span-full min-[820px]:col-span-1" : "col-start-1",
                    )}
                  >
                    {description}
                  </Text>
                </Dialog.Description>
              ) : null}
              {headerNav ? (
                <div className="col-start-2 row-start-1 flex items-center gap-1 min-[820px]:row-end-3 min-[820px]:self-center">
                  {headerNav}
                </div>
              ) : null}
              {headerActions ? (
                <div
                  className={cx(
                    "col-span-full row-start-3 flex flex-wrap items-center gap-1 min-[820px]:col-span-1 min-[820px]:row-start-1 min-[820px]:row-end-3 min-[820px]:flex-nowrap min-[820px]:self-center",
                    headerNav ? "min-[820px]:col-start-3" : "min-[820px]:col-start-2",
                  )}
                >
                  {headerActions}
                </div>
              ) : null}
              <Dialog.Close asChild>
                <IconButton
                  label="Close"
                  className={cx(
                    "-mr-1 row-start-1",
                    headerNav && headerActions
                      ? "col-start-3 min-[820px]:col-start-4 min-[820px]:row-end-3 min-[820px]:self-center"
                      : headerNav || headerActions
                        ? "col-start-3"
                        : "col-start-2",
                  )}
                >
                  <X size={16} aria-hidden />
                </IconButton>
              </Dialog.Close>
            </header>
            {subHeader ? (
              <div className="shrink-0 border-b border-line bg-surface px-5 py-3.5 min-[560px]:px-6">{subHeader}</div>
            ) : null}
            <div className={cx("min-h-0 flex-1 overflow-auto px-5 py-5 min-[560px]:px-6", bodyClassName)}>{children}</div>
            {footer ? (
              <footer className="flex flex-wrap items-center justify-end gap-2 border-t border-line px-5 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] min-[560px]:px-6">
                {typeof footer === "function" ? footer({ requestClose, dirty }) : footer}
              </footer>
            ) : null}
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
      <ConfirmDialog
        open={confirmingDiscard}
        title="Discard unsaved changes?"
        message="You have unsaved changes. Closing this panel will discard them."
        confirmLabel="Discard changes"
        onConfirm={() => {
          setConfirmingDiscard(false);
          onClose();
        }}
        onClose={() => setConfirmingDiscard(false)}
      />
    </>
  );
}
