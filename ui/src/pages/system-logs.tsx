import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowsOutSimple, Trash, WarningCircle } from "@phosphor-icons/react";
import { DataTable, type Column } from "../components/table";
import { useToast } from "../components/toast";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  ConfirmDialog,
  CopyIconButton,
  EmptyState,
  ErrorNote,
  Modal,
  PageHeader,
  cx,
  useCopy,
} from "../components/ui";
import { ApiError, api } from "../lib/api";

type Entry = {
  id: number;
  ts: number;
  level: string;
  target: string;
  message: string;
};

type Snapshot = {
  enabled: boolean;
  entries: Entry[];
  capacity: number;
};

const POLL_MS = 1_500;
/**
 * While paused the table must not move, but the count of what arrived has to come from
 * somewhere: a slower read stages the newcomers without touching the rows on screen.
 */
const PAUSED_POLL_MS = 5_000;

/** Whole-buffer read: the header count and the Clear confirmation must name every entry. */
const WHOLE_BUFFER = "after=0&limit=2000";

function clock(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number, width = 2) => String(n).padStart(width, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${pad(d.getMilliseconds(), 3)}`;
}

/** `clock` without milliseconds, for the header's "as of" stamp. */
function hhmmss(ms: number): string {
  return clock(ms).slice(0, 8);
}

/**
 * The element that actually scrolls the table. This page's table is not a bounded box, so
 * it is normally the app's `main-scroll` shell; a caller that caps the table height gets
 * its own region instead. Walking up from a row is cheap and survives a layout change.
 */
function scrollContainer(node: Element | null): HTMLElement | null {
  for (let el = node?.parentElement ?? null; el; el = el.parentElement) {
    const style = getComputedStyle(el);
    const scrolls = style.overflowY === "auto" || style.overflowY === "scroll";
    if (scrolls && el.scrollHeight > el.clientHeight + 1) return el;
    if (el === document.body) break;
  }
  return document.scrollingElement instanceof HTMLElement ? document.scrollingElement : null;
}

/**
 * Where a row sits in the scroll content, wherever the reader has scrolled to: the
 * difference between two readings is the distance that row itself moved.
 */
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
  "inline-flex h-6 w-6 items-center justify-center rounded-full text-faint transition-colors hover:bg-surface-3 hover:text-fg focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]";

/**
 * Opt-in platform diagnostics. The gateway always writes its console log; this page
 * streams the extra in-memory capture, which is off until someone turns it on.
 */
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
  const lastId = useRef(0);
  /** Events that arrived while the table was paused; merged on resume, never rendered. */
  const staged = useRef(new Map<number, Entry>());
  /** Set by a failed poll: if resuming then returns nothing, the gateway restarted. */
  const failing = useRef(false);
  /** The table's host, so the scroll anchor can find the top row and the scroller it lives in. */
  const tableHost = useRef<HTMLDivElement>(null);
  /**
   * Where the top row sat in the scroll content at the last commit. A poll prepends rows, so
   * every row under the reader moves down by the height of the arrivals; this is how far.
   */
  const anchor = useRef<{ row: Element | null; top: number; lastId: number }>({
    row: null,
    top: 0,
    lastId: 0,
  });
  /**
   * The pause flag as the in-flight poll closures can see it. Those closures were created
   * before the click, so they captured the old `paused`; a ref is the only way they learn that
   * the reader froze the table while their request was on the wire.
   */
  const pausedRef = useRef(false);

  /** `paused` and its ref must never disagree: the ref is what `load` checks on the way back. */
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
      staged.current.clear();
      setPendingCount(0);
      lastId.current = 0;
      return;
    }
    if (!append) {
      setEntries(snapshot.entries);
      lastId.current = snapshot.entries.at(-1)?.id ?? 0;
      return;
    }
    // An empty poll is the common case; replacing with it would wipe the buffer.
    const page = snapshot.entries;
    if (page.length === 0) return;
    // Advance the cursor from the page the gateway handed back, outside the state updater:
    // React may invoke an updater more than once (StrictMode, a replay), and a ref written in
    // there can move past what actually committed, so the next `after=` skips events.
    lastId.current = Math.max(lastId.current, page.at(-1)?.id ?? lastId.current);
    setEntries((prev) => {
      const known = new Set(prev.map((e) => e.id));
      const fresh = page.filter((e) => !known.has(e.id));
      if (fresh.length === 0) return prev;
      return [...prev, ...fresh].slice(-capacity);
    });
  };

  /**
   * Hold what arrived without touching the rows: the pause contract, used by the slow paused
   * read and by an ordinary poll that was already on the wire when the reader pressed Pause.
   * `Resume` merges this map, so nothing captured during the pause is dropped.
   */
  const stage = (snapshot: Snapshot) => {
    const buffer = staged.current;
    for (const entry of snapshot.entries) buffer.set(entry.id, entry);
    setPendingCount(buffer.size);
  };

  const load = async (append: boolean) => {
    const query = append ? `after=${lastId.current}` : WHOLE_BUFFER;
    const snapshot = await api.get<Snapshot>(`/api/system/logs?${query}`);
    // This poll left before the Pause click and landed after it. Applying it would prepend a
    // batch to the table the reader just froze — the one thing Pause promises not to do — and
    // the scroll anchor would not run for it either. Stage it like the paused poll instead:
    // the pending count names it, and Resume merges it rather than losing it. A good answer
    // still proves the gateway is back, so the "Reconnecting…" strip goes with it.
    if (append && pausedRef.current) {
      setReadError(null);
      stage(snapshot);
      return;
    }
    // A failed poll is often the gateway restarting, and its in-memory ids start over: when
    // resuming after a failure returns nothing, read the buffer once instead of sitting on
    // entries the server no longer has.
    if (append && failing.current && snapshot.entries.length === 0) {
      failing.current = false;
      return load(false);
    }
    failing.current = false;
    apply(snapshot, append);
  };

  /**
   * A read that stages what arrived without touching the rows: the pause contract. A good
   * answer also proves the gateway is back, so the "Reconnecting…" strip must go with it.
   */
  const readWhilePaused = async () => {
    const snapshot = await api.get<Snapshot>(
      `/api/system/logs?after=${lastId.current}&limit=${capacity}`,
    );
    setReadError(null);
    // `failing` is deliberately left alone here: only the load path consumes it, and it is
    // what tells a resume after a restart to re-read the whole buffer instead of sitting on
    // `after=` ids the restarted gateway no longer has.
    stage(snapshot);
  };

  /** The "Reconnecting…" strip's retry: one read, honouring whether the table is paused. */
  const retry = () => {
    const failed = (e: unknown) => {
      failing.current = true;
      setReadError(e);
    };
    void (paused ? readWhilePaused() : load(true)).catch(failed);
  };

  useEffect(() => {
    void load(false).catch(setReadError);
    // `load` only reads refs and state setters; polling owns its own interval.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!enabled) return;
    const timer = window.setInterval(() => {
      if (paused) {
        // Paused: keep the rows on screen still and only count what arrived.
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
    }, paused ? PAUSED_POLL_MS : POLL_MS);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, paused, capacity]);

  /**
   * Rows are newest first, so a poll prepends at the top. Without help, every row under a
   * reader who has scrolled down jumps by the height of the arrivals on each refresh. The row
   * at the top of the viewport is the marker: measure where it sits in the scroll content now
   * and move the scroller by exactly the distance it moved, before paint. The row is picked
   * from the viewport rather than from the head of the table because on a later page the head
   * is replaced wholesale while the row the reader is looking at usually is not.
   *
   * A reader at the very top is following the stream and is left where they are, and a paused
   * table never changes its rows, so this cannot fight the Pause control.
   */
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
    staged.current.clear();
    setPendingCount(0);
    setPausedState(true);
  };

  /**
   * Resume from the staged events, not from zero: the reader keeps their page and their
   * place, and nothing captured during the pause is dropped.
   *
   * The ids are the one thing a pause can outlive. A restarted gateway numbers its buffer
   * from 1 again, so every `after=` read of the ids on screen comes back empty and the table
   * would stay frozen for the rest of the session; a single-entry read is enough to tell a
   * restarted gateway from a quiet one.
   */
  const resume = async () => {
    const cursor = lastId.current;
    const buffered = [...staged.current.values()].sort((a, b) => a.id - b.id);
    staged.current.clear();
    setPendingCount(0);
    setPausedState(false);
    if (cursor > 0) {
      try {
        const probe = await api.get<Snapshot>(`/api/system/logs?after=0&limit=1`);
        if ((probe.entries.at(-1)?.id ?? 0) < cursor) {
          // Ids went backwards: re-read the buffer whole rather than sit on ids it lost.
          await load(false).catch(setReadError);
          return;
        }
      } catch {
        // Not a failure to report on its own: the next poll says so if it persists.
      }
    }
    if (buffered.length === 0) return;
    // Same rule as `apply`: the cursor is taken from the page we are about to merge, never
    // from inside the updater that React may run twice.
    lastId.current = Math.max(lastId.current, buffered.at(-1)?.id ?? lastId.current);
    setEntries((prev) => {
      const known = new Set(prev.map((e) => e.id));
      const fresh = buffered.filter((e) => !known.has(e.id));
      if (fresh.length === 0) return prev;
      return [...prev, ...fresh].slice(-capacity);
    });
  };

  /** Returns whether the switch was accepted, so a confirmation can stay open on error. */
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
      lastId.current = 0;
      setEntries([]);
      staged.current.clear();
      setPendingCount(0);
      setPendingClear(false);
    } catch (e) {
      setClearError(e);
    } finally {
      setClearing(false);
    }
  };

  // No optimistic removal: the row stays until the gateway answers 204 and the refetch
  // reports the new count. A 404 means it rotated out of the ring first, which is not a
  // failure to report as one.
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

  const subtitle =
    "Platform events for debugging the gateway itself. Off by default; nothing is written to disk.";

  // Newest first: the buffer grows at the end, and a paged table must open on the events
  // that just happened rather than on the oldest page of a 2,000-entry ring.
  const logRows = useMemo(() => [...entries].reverse(), [entries]);

  const logColumns: Array<Column<Entry>> = [
    {
      key: "ts",
      title: "Time",
      width: "104px",
      className: "font-mono tnum",
      render: (entry) => clock(entry.ts),
    },
    {
      key: "level",
      title: "Level",
      width: "76px",
      className: "font-mono",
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
      // A diagnostic message is prose: let it wrap instead of hiding it behind a hover
      // tooltip no keyboard user can reach. Long ones clamp here and open in full below.
      wrap: true,
      render: (entry) => (
        <div className="line-clamp-3 whitespace-pre-wrap [overflow-wrap:anywhere]">{entry.message}</div>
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
              // 24px keeps the row inside both density heights (36px compact, 48px roomy).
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

  const controls = (
    <>
      {enabled !== null && <Badge tone={enabled ? "pos" : "neutral"}>{enabled ? "capturing" : "off"}</Badge>}
      <Button
        variant={enabled ? "quiet" : "primary"}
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
        {busy ? "Saving…" : enabled ? "Disable logging" : "Enable logging"}
      </Button>
      <Button
        variant="quiet"
        onClick={() => {
          setClearError(null);
          setPendingClear(true);
        }}
        disabled={!enabled || entries.length === 0 || clearing}
      >
        Clear
      </Button>
    </>
  );

  const body = (
    <>
      <PageHeader
        title="System logs"
        subtitle={subtitle}
        actions={
          <>
            <Link
              to="/system/health"
              className="inline-flex h-8 items-center rounded-full border border-line bg-surface px-3 text-body text-muted transition-colors hover:border-line-strong hover:bg-surface-3 hover:text-fg"
            >
              System health →
            </Link>
            {controls}
          </>
        }
      />

      {failure ? (
        <div className="mb-4">
          <ErrorNote error={failure} />
        </div>
      ) : null}

      <Card>
        <CardHeader
          title="Gateway events"
          action={
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-caption text-faint tnum">
                {entries.length.toLocaleString()} / {capacity.toLocaleString()} in memory
              </span>
              {enabled ? (
                <Button
                  size="sm"
                  variant="quiet"
                  onClick={paused ? resume : pause}
                  aria-pressed={paused}
                  title={
                    paused
                      ? "Show new events again"
                      : "Hold this table still; the gateway keeps capturing"
                  }
                >
                  {paused ? "Resume" : "Pause"}
                </Button>
              ) : null}
            </div>
          }
        />

        {/*
          One strip, always present, one fixed height in both states. The paused banner used to
          be inserted above the table, which pushed every row down by the banner's own height
          at the very moment the reader pressed Pause — the rows had not changed, so the scroll
          anchor in `useLayoutEffect` had nothing to correct. A slot that exists at a fixed
          height before the table cannot move it. The running copy has to be real: an empty bar
          would be a placeholder the reader has to look past.
        */}
        {enabled ? (
          <div className="flex h-9 items-center gap-x-2 border-b border-line bg-surface-2 px-4 text-small text-muted">
            {paused ? (
              <>
                <span className="shrink-0 font-semibold text-fg">Paused</span>
                <span className="hidden min-w-0 truncate md:inline">
                  Capture keeps running in the gateway; this table is frozen.
                </span>
                {/* The strip must stay one line at 320px with Resume reachable, so the count
                    has a short form below `sm` and the full sentence above it. */}
                <span className="hidden shrink-0 whitespace-nowrap tnum sm:inline">
                  {pendingCount === 0
                    ? "No new events yet."
                    : `${pendingCount.toLocaleString()} new event${pendingCount === 1 ? "" : "s"} waiting.`}
                </span>
                <span className="shrink-0 whitespace-nowrap tnum sm:hidden">
                  {pendingCount === 0 ? "none waiting" : `${pendingCount.toLocaleString()} new`}
                </span>
                <Button
                  size="sm"
                  variant="quiet"
                  className="ml-auto shrink-0"
                  onClick={resume}
                >
                  Resume
                </Button>
              </>
            ) : (
              <>
                <span className="shrink-0 font-semibold text-fg">Live</span>
                <span className="min-w-0 truncate">
                  Following the stream; new events appear at the top as they arrive.
                </span>
                {lastUpdate ? (
                  <span className="ml-auto shrink-0 text-caption text-faint tnum">
                    read {hhmmss(lastUpdate)}
                  </span>
                ) : null}
              </>
            )}
          </div>
        ) : null}

        {readError && enabled !== null ? (
          <div className="border-b border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] px-4 py-2 text-small text-[var(--color-warn-ink)]">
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
                className="rounded-sm font-medium underline underline-offset-2 hover:opacity-80 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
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
          <div className="px-5 py-8 text-small text-faint">loading…</div>
        ) : !enabled ? (
          <EmptyState>
            <div>System logging is off.</div>
            <div className="mt-1.5 max-w-[460px] text-small text-muted">
              Enabling captures the gateway’s own log events in memory so you can debug a
              failure here. It is not persisted, and prompt or response content is never logged.
            </div>
          </EmptyState>
        ) : (
          // `overflow-anchor` off: the browser's own scroll anchoring would apply the same
          // correction this component measures, and the rows would jump twice.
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
      </Card>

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
        confirmLabel="Disable logging"
        busy={busy}
        error={failure}
        onConfirm={() => void setLogging(false).then((ok) => setPendingStop(!ok))}
        onClose={() => setPendingStop(false)}
      />
    </>
  );

  return <div className="mx-auto max-w-[1160px]">{body}</div>;
}

export default SystemLogs;