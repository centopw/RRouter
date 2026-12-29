import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowsOutSimple, Trash, WarningCircle } from "@phosphor-icons/react";
import { LogArt } from "../components/hero-art";
import { HERO_PRIMARY, HERO_SECONDARY, HeroTile, Tile, TileGrid } from "../components/molecules/Tile";
import { DataTable, type Column } from "../components/table";
import { useToast } from "../components/toast";
import {
  Button,
  ConfirmDialog,
  CopyIconButton,
  ErrorNote,
  Modal,
  PageHeader,
  cx,
  useCopy,
} from "../components/ui";
import { ApiError, api } from "../lib/api";
import { usePageVisible } from "../lib/use-page-visible";
import {
  beginPause,
  createCursorState,
  drainStaged,
  pollAction,
  resetCursors,
  runPausedPoll,
  stageSnapshot,
  syncCursor,
  type SystemLogEntry as Entry,
  type SystemLogSnapshot as Snapshot,
} from "./system-logs-state";

const POLL_MS = 1_500;
const PAUSED_POLL_MS = 5_000;

const WHOLE_BUFFER = "after=0&limit=2000";

function clock(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number, width = 2) => String(n).padStart(width, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
}

function hhmmss(ms: number): string {
  return clock(ms).slice(0, 8);
}

function scrollContainer(node: Element | null): HTMLElement | null {
  for (let el = node?.parentElement ?? null; el; el = el.parentElement) {
    const style = getComputedStyle(el);
    const scrolls = style.overflowY === "auto" || style.overflowY === "scroll";
    if (scrolls && el.scrollHeight > el.clientHeight + 1) return el;
    if (el === document.body) break;
  }
  return document.scrollingElement instanceof HTMLElement ? document.scrollingElement : null;
}

function contentTop(node: Element, scroller: HTMLElement): number {
  const root = scroller === document.scrollingElement || scroller === document.documentElement;
  const origin = root ? 0 : scroller.getBoundingClientRect().top;
  return node.getBoundingClientRect().top - origin + scroller.scrollTop;
}

const LEVEL_TONE: Record<string, string> = {
  ERROR: "text-[var(--color-neg)]",
  WARN: "text-[var(--color-warn-ink)]",
  INFO: "text-muted",
  DEBUG: "text-faint",
  TRACE: "text-faint",
};

const ROW_ACTION =
  "inline-flex size-8 max-sm:size-11 items-center justify-center rounded-lg text-faint transition-colors hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";

export function SystemLogs() {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [capacity, setCapacity] = useState(2000);
  const [busy, setBusy] = useState(false);
  const [readError, setReadError] = useState<unknown>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const [lastUpdate, setLastUpdate] = useState<number | null>(null);
  const [paused, setPaused] = useState(false);
  const [pendingCount, setPendingCount] = useState(0);
  const [detail, setDetail] = useState<Entry | null>(null);
  const [pendingDelete, setPendingDelete] = useState<Entry | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [deleteError, setDeleteError] = useState<unknown>(null);
  const [pendingClear, setPendingClear] = useState(false);
  const [clearing, setClearing] = useState(false);
  const [clearError, setClearError] = useState<unknown>(null);
  const [pendingStop, setPendingStop] = useState(false);
  const toast = useToast();
  const [copied, copy] = useCopy();
  const cursor = useRef(createCursorState());
  const pausedPollInFlight = useRef(false);
  const failing = useRef(false);
  const tableHost = useRef<HTMLDivElement>(null);
  const anchor = useRef<{ row: Element | null; top: number; lastId: number }>({
    row: null,
    top: 0,
    lastId: 0,
  });
  const pausedRef = useRef(false);
  const pageVisible = usePageVisible();
  const wasHidden = useRef(false);

  const setPausedState = (next: boolean) => {
    pausedRef.current = next;
    setPaused(next);
  };

  const apply = (snapshot: Snapshot, append: boolean) => {
    setReadError(null);
    setEnabled(snapshot.enabled);
    setCapacity(snapshot.capacity);
    setLastUpdate(Date.now());
    if (!snapshot.enabled) {
      setEntries([]);
      setPausedState(false);
      resetCursors(cursor.current);
      setPendingCount(0);
      return;
    }
    if (!append) {
      setEntries(snapshot.entries);
      syncCursor(cursor.current, snapshot.entries.at(-1)?.id ?? 0);
      return;
    }
    const page = snapshot.entries;
    if (page.length === 0) return;
    syncCursor(
      cursor.current,
      Math.max(cursor.current.lastId, page.at(-1)?.id ?? cursor.current.lastId),
    );
    setEntries((prev) => {
      const known = new Set(prev.map((e) => e.id));
      const fresh = page.filter((e) => !known.has(e.id));
      if (fresh.length === 0) return prev;
      return [...prev, ...fresh].slice(-capacity);
    });
  };

  const stage = (snapshot: Snapshot) => {
    setPendingCount(stageSnapshot(cursor.current, snapshot.entries));
  };

  const load = async (append: boolean) => {
    const query = append ? `after=${cursor.current.lastId}` : WHOLE_BUFFER;
    const snapshot = await api.get<Snapshot>(`/api/system/logs?${query}`);
    if (append && pausedRef.current) {
      if (!snapshot.enabled) {
        failing.current = false;
        apply(snapshot, true);
        return;
      }
      failing.current = false;
      setReadError(null);
      stage(snapshot);
      return;
    }
    if (append && failing.current && snapshot.entries.length === 0) {
      failing.current = false;
      return load(false);
    }
    failing.current = false;
    apply(snapshot, append);
  };

  const readWhilePaused = async () => {
    await runPausedPoll({
      inFlight: pausedPollInFlight,
      cursor: cursor.current,
      capacity,
      isPaused: () => pausedRef.current,
      fetchSnapshot: (query) => api.get<Snapshot>(`/api/system/logs?${query}`),
      onDisabled: (snapshot) => {
        failing.current = false;
        apply(snapshot, true);
      },
      onStaged: (count) => {
        failing.current = false;
        setReadError(null);
        setPendingCount(count);
      },
    });
  };

  const retry = () => {
    const failed = (e: unknown) => {
      failing.current = true;
      setReadError(e);
    };
    void (paused ? readWhilePaused() : load(true)).catch(failed);
  };

  useEffect(() => {
    void load(false).catch(setReadError);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const decision = pollAction({
      enabled,
      paused,
      pageVisible,
      wasHidden: wasHidden.current,
    });
    wasHidden.current = decision.nextWasHidden;
    if (!decision.schedule) return;
    const poll = (mode: "live" | "paused") => {
      if (mode === "paused") {
        void readWhilePaused().catch((e) => {
          failing.current = true;
          setReadError(e);
        });
        return;
      }
      void load(true).catch((e) => {
        failing.current = true;
        setReadError(e);
      });
    };
    if (decision.immediate !== null) {
      poll(decision.immediate);
    }
    const timer = window.setInterval(
      () => poll(paused ? "paused" : "live"),
      paused ? PAUSED_POLL_MS : POLL_MS,
    );
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, paused, capacity, pageVisible]);

  useLayoutEffect(() => {
    const host = tableHost.current;
    const first = host?.querySelector("tbody tr") ?? null;
    const scroller = first ? scrollContainer(first) : null;
    const previous = anchor.current;
    const newest = entries.at(-1)?.id ?? 0;

    if (scroller && previous.row?.isConnected && previous.lastId > 0 && newest > previous.lastId) {
      const moved = contentTop(previous.row, scroller) - previous.top;
      if (moved !== 0 && scroller.scrollTop > 1) {
        scroller.scrollTop = Math.max(0, scroller.scrollTop + moved);
      }
    }

    const edge = scroller?.getBoundingClientRect().top ?? 0;
    const marker =
      host && scroller
        ? ([...host.querySelectorAll("tbody tr")].find(
            (row) => row.getBoundingClientRect().bottom > edge + 1,
          ) ?? first)
        : null;
    anchor.current = {
      row: marker,
      top: marker && scroller ? contentTop(marker, scroller) : 0,
      lastId: newest,
    };
  }, [entries]);

  const pause = () => {
    beginPause(cursor.current);
    setPendingCount(0);
    setPausedState(true);
  };

  const resume = async () => {
    const lastRenderedId = cursor.current.lastId;
    const buffered = drainStaged(cursor.current);
    setPendingCount(0);
    setPausedState(false);
    if (lastRenderedId > 0) {
      try {
        const probe = await api.get<Snapshot>(`/api/system/logs?after=0&limit=1`);
        if ((probe.entries.at(-1)?.id ?? 0) < lastRenderedId) {
          await load(false).catch(setReadError);
          return;
        }
      } catch {
      }
    }
    if (buffered.length === 0) return;
    syncCursor(
      cursor.current,
      Math.max(cursor.current.lastId, buffered.at(-1)?.id ?? cursor.current.lastId),
    );
    setEntries((prev) => {
      const known = new Set(prev.map((e) => e.id));
      const fresh = buffered.filter((e) => !known.has(e.id));
      if (fresh.length === 0) return prev;
      return [...prev, ...fresh].slice(-capacity);
    });
  };

  const setLogging = async (next: boolean): Promise<boolean> => {
    setBusy(true);
    setFailure(null);
    try {
      await api.put<{ enabled: boolean }>("/api/system/logs", { enabled: next });
      if (next) await api.del(`/api/system/logs`);
      await load(false);
      return true;
    } catch (e) {
      setFailure(e);
      return false;
    } finally {
      setBusy(false);
    }
  };

  const clearBuffer = async () => {
    setClearing(true);
    setClearError(null);
    try {
      await api.del(`/api/system/logs`);
      resetCursors(cursor.current);
      setEntries([]);
      setPendingCount(0);
      setPendingClear(false);
    } catch (e) {
      setClearError(e);
    } finally {
      setClearing(false);
    }
  };

  const deleteEntry = async () => {
    if (!pendingDelete) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await api.del(`/api/system/logs/${pendingDelete.id}`);
      toast.success("Log entry deleted");
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) {
        setDeleteError(e);
        setDeleting(false);
        return;
      }
      toast.info("That entry was already gone", "It rotated out of the buffer before the delete.");
    }
    setDeleting(false);
    setPendingDelete(null);
    await load(false).catch(setReadError);
  };

  const logRows = useMemo(() => [...entries].reverse(), [entries]);

  const logColumns: Array<Column<Entry>> = [
    {
      key: "ts",
      title: "Time",
      width: "96px",
      className: "tnum",
      render: (entry) => hhmmss(entry.ts),
      cellTitle: (entry) => clock(entry.ts),
    },
    {
      key: "level",
      title: "Level",
      width: "84px",
      className: "font-mono max-[600px]:hidden",
      render: (entry) => (
        <span className={cx("font-semibold", LEVEL_TONE[entry.level] ?? "text-muted")}>
          {entry.level}
        </span>
      ),
      cellTitle: (entry) => entry.level,
    },
    {
      key: "message",
      title: "Message",
      className: "font-mono",
      wrap: true,
      render: (entry) => (
        <div className="line-clamp-3 whitespace-pre-wrap [overflow-wrap:anywhere]">
          <span className={cx("font-semibold min-[601px]:hidden", LEVEL_TONE[entry.level] ?? "text-muted")}>{entry.level} </span>
          {entry.message}
        </div>
      ),
    },
    {
      key: "target",
      title: "Target",
      width: "240px",
      className: "hidden font-mono text-faint min-[900px]:table-cell",
      render: (entry) => entry.target,
      cellTitle: (entry) => entry.target,
    },
    {
      key: "actions",
      title: "Actions",
      srOnlyTitle: true,
      align: "right",
      width: "112px",
      className: "max-[600px]:hidden",
      render: (entry) => {
        const what = `log entry ${clock(entry.ts)} ${entry.level}`;
        return (
          <span className="inline-flex items-center gap-0.5">
            <button
              type="button"
              aria-label={`Open ${what}`}
              title={`Open ${what}`}
              onClick={() => setDetail(entry)}
              className={ROW_ACTION}
            >
              <ArrowsOutSimple size={14} aria-hidden />
            </button>
            <CopyIconButton value={entry.message} label={`Copy message of ${what}`} />
            <button
              type="button"
              aria-label={`Delete ${what}`}
              title={`Delete ${what}`}
              onClick={() => {
                setDeleteError(null);
                setPendingDelete(entry);
              }}
              className={cx(
                ROW_ACTION,
                "hover:bg-[var(--color-neg-tint)] hover:text-[var(--color-neg-ink)]",
              )}
            >
              <Trash size={14} aria-hidden />
            </button>
          </span>
        );
      },
    },
  ];

  const body = (
    <>
      <PageHeader
        title="System logs"
        actions={
          <Link to="/system/health" className="inline-flex h-11 items-center rounded-xl bg-surface px-4 text-body font-medium text-fg transition-colors hover:bg-surface-2">
            Open health
          </Link>
        }
      />

      {failure ? (
        <div className="mb-2.5">
          <ErrorNote error={failure} />
        </div>
      ) : null}

      <TileGrid className="mb-2.5">
        <HeroTile
          tone="cyan"
          title={enabled === null ? "Gateway events" : enabled ? "Recording events" : "Logs are off"}
          detail="The gateway's own events, for finding out why something failed. Prompts and replies are never logged."
          art={<LogArt on={enabled === true} />}
        >
          <button
            type="button"
            className={enabled ? HERO_SECONDARY : HERO_PRIMARY}
            onClick={
              enabled
                ? () => {
                    setFailure(null);
                    setPendingStop(true);
                  }
                : () => void setLogging(true)
            }
            disabled={busy || enabled === null}
          >
            {busy ? "Saving…" : enabled ? "Turn off" : "Turn on"}
          </button>
        </HeroTile>
        <Tile
          title="In memory"
          span="col-span-12 min-[1180px]:col-span-4"
          aside={
            <Button
              size="sm"
              variant="quiet"
              onClick={() => {
                setClearError(null);
                setPendingClear(true);
              }}
              disabled={!enabled || entries.length === 0 || clearing}
            >
              Clear
            </Button>
          }
        >
          <p className="text-kpi font-bold tnum">{entries.length.toLocaleString()}</p>
          <p className="text-small text-muted">of {capacity.toLocaleString()} events</p>
        </Tile>
      </TileGrid>
      <p className="mt-2.5 mb-2.5 px-2 text-small text-muted text-pretty">
        The oldest are dropped first, and nothing is written to disk.
      </p>

      <Tile
        title="Events"
        flush
        aside={
          enabled ? (
            <span className="flex flex-wrap items-center gap-3">
              <span role="status" className="tnum">
                {paused
                  ? pendingCount === 0 ? "Paused, nothing new" : `Paused, ${pendingCount.toLocaleString()} new`
                  : lastUpdate ? `Live, read at ${hhmmss(lastUpdate)}` : "Live"}
              </span>
              <Button size="sm" variant="secondary" onClick={paused ? resume : pause} aria-pressed={paused}>
                {paused ? "Resume" : "Pause"}
              </Button>
            </span>
          ) : undefined
        }
      >
        {readError && enabled !== null ? (
          <div className="mx-4 mb-3 rounded-xl bg-[var(--color-warn-tint)] px-4 py-2.5 text-small text-[var(--color-warn-ink)]">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
              <WarningCircle size={14} aria-hidden className="shrink-0" />
              <span className="font-semibold">Reconnecting…</span>
              <span>
                Showing the last good snapshot
                {lastUpdate ? ` from ${hhmmss(lastUpdate)}` : ""}. The gateway keeps capturing.
              </span>
              <button
                type="button"
                onClick={retry}
                className="inline-flex max-sm:min-h-11 items-center rounded-sm font-medium underline underline-offset-2 hover:opacity-80 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
              >
                Retry now
              </button>
            </div>
            <p className="mt-0.5 pl-[22px] text-caption [overflow-wrap:anywhere]">
              {readError instanceof Error ? readError.message : String(readError)}
            </p>
          </div>
        ) : null}

        {readError && enabled === null ? (
          <ErrorNote
            title="Could not load system logs"
            error={readError}
            onRetry={() => void load(false).catch(setReadError)}
          />
        ) : enabled === null ? (
          <div className="px-4 pb-4 text-body text-muted">Reading logs…</div>
        ) : !enabled ? (
          <p className="px-4 pb-4 text-body text-muted">Turn logs on to see events here as they happen.</p>
        ) : (
          <div ref={tableHost} className="[overflow-anchor:none]">
            <DataTable<Entry>
              columns={logColumns}
              rows={logRows}
              rowKey={(entry) => String(entry.id)}
              tableLayout="fixed"
              caption="Gateway events"
              scrollLabel="events"
              empty="Capturing. New platform events appear here."
            />
          </div>
        )}
      </Tile>

      <Modal
        open={detail !== null}
        onClose={() => setDetail(null)}
        title="Log entry"
        description={
          detail ? `${detail.level} · ${clock(detail.ts)} · ${detail.target}` : undefined
        }
        variant="dialog"
        width="lg"
        footer={
          detail ? (
            <>
              <span role="status" aria-live="polite" className="sr-only">
                {copied === detail.message ? "Copied to clipboard" : ""}
              </span>
              <Button onClick={() => setDetail(null)}>Close</Button>
              <Button variant="secondary" onClick={() => void copy(detail.message)}>
                {copied === detail.message ? "Copied" : "Copy message"}
              </Button>
            </>
          ) : null
        }
      >
        {detail ? (
          <>
            <pre className="max-h-[60vh] overflow-auto whitespace-pre-wrap [overflow-wrap:anywhere] rounded-[var(--radius-surface)] border border-line bg-surface-2 p-3 font-mono text-small text-fg">
              {detail.message}
            </pre>
            <dl className="mt-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-small">
              <dt className="text-muted">Time</dt>
              <dd className="font-mono tnum">
                {clock(detail.ts)} · {new Date(detail.ts).toLocaleDateString()}
              </dd>
              <dt className="text-muted">Target</dt>
              <dd className="font-mono [overflow-wrap:anywhere]">{detail.target}</dd>
            </dl>
          </>
        ) : null}
      </Modal>

      <ConfirmDialog
        open={pendingDelete !== null}
        title="Delete this log entry?"
        message={
          pendingDelete ? (
            <>
              <span className="font-mono">{pendingDelete.level}</span> at{" "}
              <span className="font-mono tnum">{clock(pendingDelete.ts)}</span> on{" "}
              <span className="font-mono tnum">
                {new Date(pendingDelete.ts).toLocaleDateString()}
              </span>
              . It is dropped from the in-memory buffer and cannot be recovered.
            </>
          ) : null
        }
        confirmLabel="Delete entry"
        busy={deleting}
        error={deleteError}
        onConfirm={() => void deleteEntry()}
        onClose={() => {
          setPendingDelete(null);
          setDeleteError(null);
        }}
      />

      <ConfirmDialog
        open={pendingClear}
        title="Delete every buffered entry?"
        message={
          <>
            Delete all {entries.length.toLocaleString()} buffered entries? They are dropped
            from memory and cannot be recovered.
          </>
        }
        confirmLabel="Delete all"
        busy={clearing}
        error={clearError}
        onConfirm={() => void clearBuffer()}
        onClose={() => {
          setPendingClear(false);
          setClearError(null);
        }}
      />

      <ConfirmDialog
        open={pendingStop}
        title="Stop capturing logs?"
        message={
          <>
            Turning logging off also deletes{" "}
            {entries.length === 0 ? "the buffer" : `all ${entries.length.toLocaleString()} buffered entries`}:
            the gateway drops them from memory and they cannot be recovered.
          </>
        }
        confirmLabel="Turn off logs"
        busy={busy}
        error={failure}
        onConfirm={() => void setLogging(false).then((ok) => setPendingStop(!ok))}
        onClose={() => setPendingStop(false)}
      />
    </>
  );

  return body;
}

export default SystemLogs;
