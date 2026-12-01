import { createContext, useCallback, useContext, useMemo, useRef, useState, type ReactNode } from "react";
import * as ToastPrimitive from "@radix-ui/react-toast";
import { CheckCircle, Info, WarningCircle, X } from "@phosphor-icons/react";
import { cx } from "../lib/cx";

type Tone = "pos" | "neg" | "info";
type Toast = { id: number; tone: Tone; title: string; detail?: string };
type Api = {
  success: (title: string, detail?: string) => void;
  error: (title: string, detail?: string) => void;
  info: (title: string, detail?: string) => void;
};

/**
 * Toasts are ambient feedback, so the context defaults to a no-op API: a page must never
 * fail because the provider is missing. That happens for real under HMR and when a build
 * splits `toast.tsx` into two chunks — the page then resolves a different context instance
 * than the provider populated, and a throwing hook would take the whole route down.
 */
const noopToast: Api = {
  success: () => {},
  error: () => {},
  info: () => {},
};

const ToastContext = createContext<Api>(noopToast);

/** Transient feedback built on Radix Toast; announcements and dismissal are Radix's. */
export function ToastProvider({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<Toast[]>([]);
  const next = useRef(1);

  const push = useCallback((tone: Tone, title: string, detail?: string) => {
    const id = next.current++;
    setItems((current) => [...current.slice(-3), { id, tone, title, detail }]);
  }, []);

  const dismiss = useCallback((id: number) => {
    setItems((current) => current.filter((item) => item.id !== id));
  }, []);

  const api = useMemo<Api>(
    () => ({
      success: (title, detail) => push("pos", title, detail),
      error: (title, detail) => push("neg", title, detail),
      info: (title, detail) => push("info", title, detail),
    }),
    [push],
  );

  return (
    <ToastContext.Provider value={api}>
      <ToastPrimitive.Provider swipeDirection="right" duration={5000}>
        {children}
        {items.map((item) => {
          const Icon = item.tone === "pos" ? CheckCircle : item.tone === "neg" ? WarningCircle : Info;
          return (
            <ToastPrimitive.Root
              key={item.id}
              open
              onOpenChange={(open) => {
                if (!open) dismiss(item.id);
              }}
              role={item.tone === "neg" ? "alert" : "status"}
              className={cx(
                "toast-root pointer-events-auto flex items-start gap-2.5 rounded-[var(--radius-overlay)] border px-3.5 py-3 shadow-[var(--shadow-popover)]",
                item.tone === "pos" && "border-[var(--color-pos-line)] bg-[var(--color-pos-tint)] text-[var(--color-pos-ink)]",
                item.tone === "neg" && "border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] text-[var(--color-neg-ink)]",
                item.tone === "info" && "border-line-strong bg-surface text-fg",
              )}
            >
              <Icon size={17} aria-hidden className="mt-0.5 shrink-0" />
              <div className="min-w-0 flex-1">
                <ToastPrimitive.Title className="text-small font-semibold">{item.title}</ToastPrimitive.Title>
                {item.detail ? (
                  <ToastPrimitive.Description className="mt-0.5 break-words text-caption opacity-85">
                    {item.detail}
                  </ToastPrimitive.Description>
                ) : null}
              </div>
              <ToastPrimitive.Close asChild>
                <button
                  type="button"
                  aria-label="Dismiss notification"
                  className="shrink-0 rounded-full p-0.5 opacity-60 hover:opacity-100"
                >
                  <X size={13} aria-hidden />
                </button>
              </ToastPrimitive.Close>
            </ToastPrimitive.Root>
          );
        })}
        <ToastPrimitive.Viewport className="pointer-events-none fixed bottom-4 right-4 z-[var(--z-toast)] flex w-[min(360px,calc(100vw-2rem))] flex-col gap-2 outline-none" />
      </ToastPrimitive.Provider>
    </ToastContext.Provider>
  );
}

let warnedMissingProvider = false;

/** Never throws: without a provider the returned API does nothing. */
export function useToast(): Api {
  const api = useContext(ToastContext);
  if (import.meta.env.DEV && api === noopToast && !warnedMissingProvider) {
    warnedMissingProvider = true;
    console.warn(
      "useToast: no ToastProvider above this component (a duplicate toast.tsx module instance will do this); toasts are disabled here.",
    );
  }
  return api;
}
