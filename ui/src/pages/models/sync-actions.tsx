import { useEffect, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowsClockwise, CaretDown, CloudArrowDown } from "@phosphor-icons/react";
import { api, type ModelProvider, type SyncResult } from "../../lib/api";
import { qk } from "../../lib/queries";
import { useToast } from "../../components/toast";
import { Button } from "../../components/ui";
import { cx } from "../../lib/cx";
import {
  SYNC_STATUS_KEY,
  fetchAllToast,
  fetchOneToast,
  listableProviders,
  syncPill,
  type FetchAllSummary,
  type FetchedOne,
  type SyncStatusPayload,
} from "./sync-state";

export function ModelSyncActions({ providers }: { providers: ModelProvider[] }) {
  const client = useQueryClient();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const menu = useRef<HTMLDivElement>(null);

  const status = useQuery({
    queryKey: SYNC_STATUS_KEY,
    queryFn: () => api.get<SyncStatusPayload>("/api/models/sync"),
    staleTime: 30_000,
    refetchInterval: 60_000,
  });

  useEffect(() => {
    const tick = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(tick);
  }, []);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: MouseEvent) => {
      if (menu.current && !menu.current.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const invalidate = () => {
    void client.invalidateQueries({ queryKey: qk.models });
    void client.invalidateQueries({ queryKey: qk.modelProviders });
    void client.invalidateQueries({ queryKey: qk.system });
    void client.invalidateQueries({ queryKey: SYNC_STATUS_KEY });
  };

  const sync = useMutation({
    mutationFn: () => api.post<SyncResult>("/api/models/sync"),
    onSuccess: (result) => {
      toast.success(
        "Model metadata synced",
        `${result.models.toLocaleString()} models · ${result.providers.toLocaleString()} providers`,
      );
      invalidate();
    },
    onError: (error) =>
      toast.error("Metadata sync failed", error instanceof Error ? error.message : String(error)),
  });

  const fetchAll = useMutation({
    mutationFn: () => api.post<FetchAllSummary>("/api/models/fetch", { all: true }),
    onSuccess: (summary) => {
      const result = fetchAllToast(summary);
      if (result.tone === "error") toast.error(result.title, result.detail);
      else toast.success(result.title, result.detail);
      invalidate();
    },
    onError: (error) =>
      toast.error("Provider fetch failed", error instanceof Error ? error.message : String(error)),
  });

  const fetchOne = useMutation({
    mutationFn: (provider: string) =>
      api.post<FetchedOne>("/api/models/fetch", { provider }),
    onSuccess: (result) => {
      const feedback = fetchOneToast(result);
      toast.success(feedback.title, feedback.detail);
      invalidate();
    },
    onError: (error) =>
      toast.error("Provider fetch failed", error instanceof Error ? error.message : String(error)),
  });

  const targets = listableProviders(providers);
  const busyProvider = fetchOne.isPending ? (fetchOne.variables ?? null) : null;
  const busy = sync.isPending || fetchAll.isPending || fetchOne.isPending;
  const pill = syncPill(status.data, Math.floor(now / 1000));

  const runOne = (provider: string) => {
    setOpen(false);
    fetchOne.mutate(provider);
  };

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {pill ? (
        <span
          className="inline-flex items-center gap-1.5 rounded-full border border-bgw-border bg-bgw-elevated px-2.5 py-1 font-mono text-[11px] tabular-nums text-bgw-muted"
          title="Background refresh runs models.dev metadata and every listable provider's model list"
          aria-live="polite"
        >
          <span
            aria-hidden
            className={cx(
              "h-1.5 w-1.5 rounded-full",
              busy ? "animate-pulse bg-bgw-primary" : "bg-emerald-500",
            )}
          />
          {pill}
        </span>
      ) : null}

      <Button
        variant="secondary"
        size="sm"
        loading={sync.isPending}
        pendingLabel="Syncing…"
        onClick={() => sync.mutate()}
        ariaLabel="Sync model metadata from models.dev"
        title="Rebuild model metadata from models.dev"
      >
        <ArrowsClockwise size={14} aria-hidden />
        Sync metadata
      </Button>

      <div className="relative" ref={menu}>
        <button
          type="button"
          aria-haspopup="menu"
          aria-expanded={open}
          onClick={() => setOpen((current) => !current)}
          className="inline-flex h-7 items-center gap-1.5 rounded-[var(--comp-button-radius)] border border-bgw-border bg-bgw-elevated px-2.5 text-label-md font-medium text-fg transition-colors hover:bg-bgw-subtle focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
        >
          <CloudArrowDown size={14} aria-hidden />
          Fetch from provider
          <CaretDown
            size={11}
            aria-hidden
            className={cx("transition-transform", open && "rotate-180")}
          />
        </button>

        {open ? (
          <div
            role="menu"
            aria-label="Fetch models from a provider"
            className="absolute right-0 top-full z-30 mt-1 w-72 overflow-hidden rounded-xl border border-bgw-border bg-bgw-surface shadow-[var(--shadow-popover)]"
          >
            <button
              type="button"
              role="menuitem"
              disabled={busy}
              onClick={() => {
                setOpen(false);
                fetchAll.mutate();
              }}
              className="flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left text-xs font-semibold text-bgw-ink transition-colors hover:bg-bgw-subtle disabled:cursor-not-allowed disabled:opacity-60"
            >
              <span className="inline-flex items-center gap-2">
                <CloudArrowDown size={14} aria-hidden />
                Fetch all providers
              </span>
              {fetchAll.isPending ? (
                <span
                  aria-hidden
                  className="h-3 w-3 animate-spin rounded-full border-2 border-current border-t-transparent"
                />
              ) : (
                <span className="font-mono text-[11px] font-normal tabular-nums text-bgw-muted">
                  {targets.length}
                </span>
              )}
            </button>

            <div className="border-t border-bgw-border" />

            <p className="px-3 pb-1 pt-2 text-[10px] font-semibold uppercase tracking-wide text-bgw-muted">
              Connected providers
            </p>
            <div className="max-h-72 overflow-auto pb-1">
              {targets.length === 0 ? (
                <p className="px-3 pb-2 text-xs text-bgw-muted">
                  No provider exposes a model list yet.
                </p>
              ) : (
                targets.map((provider) => {
                  const running = busyProvider === provider.id;
                  return (
                    <button
                      key={provider.id}
                      type="button"
                      role="menuitem"
                      disabled={busy}
                      onClick={() => runOne(provider.id)}
                      className="flex w-full items-center justify-between gap-3 px-3 py-2 text-left text-xs text-bgw-ink transition-colors hover:bg-bgw-subtle disabled:cursor-not-allowed disabled:opacity-60"
                    >
                      <span className="truncate">{provider.display}</span>
                      {running ? (
                        <span
                          aria-hidden
                          className="h-3 w-3 shrink-0 animate-spin rounded-full border-2 border-current border-t-transparent"
                        />
                      ) : (
                        <span className="shrink-0 font-mono text-[11px] tabular-nums text-bgw-muted">
                          fetch
                        </span>
                      )}
                    </button>
                  );
                })
              )}
            </div>
          </div>
        ) : null}
      </div>
    </div>
  );
}
