import { Component, useEffect, useState, type ReactNode } from "react";
import { isRouteErrorResponse, useRouteError } from "react-router-dom";
import { clearChunkReload, isStaleChunk } from "./build-updates";

/** Route errors keep the shell usable: the sidebar stays, the page explains itself. */
export function RouteError() {
  const error = useRouteError();
  const stale = isStaleChunk(error);
  const detail = isRouteErrorResponse(error)
    ? `${error.status} ${error.statusText}`
    : error instanceof Error
      ? error.message
      : String(error);

  return (
    <div className="mx-auto max-w-[560px] py-16 text-center">
      <h1 className="text-subtitle font-bold">{stale ? "This dashboard was updated" : "This page failed to load"}</h1>
      <p className="mt-2 text-body text-muted">
        {stale
          ? "A newer build is running. Reload to pick up its files."
          : "The page could not be rendered. The rest of the dashboard still works."}
      </p>
      <pre className="mt-4 max-h-40 overflow-auto rounded-lg border border-line bg-surface-2 p-3 text-left font-mono text-caption text-faint">
        {detail}
      </pre>
      <div className="mt-5 flex justify-center gap-2">
        <button
          onClick={() => {
            clearChunkReload();
            window.location.reload();
          }}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-accent px-3 text-body font-semibold text-[var(--color-accent-ink)] hover:brightness-110"
        >
          reload
        </button>
        <a
          href={`${import.meta.env.BASE_URL}activity`}
          className="inline-flex h-8 items-center rounded-lg border border-line bg-surface-2 px-3 text-body text-fg hover:border-line-strong"
        >
          go to activity
        </a>
      </div>
    </div>
  );
}

export function NotFound() {
  return (
    <div className="text-body text-muted">
      No such page.{" "}
      <a className="underline" href={`${import.meta.env.BASE_URL}activity`}>
        Back to activity
      </a>
      .
    </div>
  );
}

/** Last line of defence: a crash outside the router still renders something usable. */
export class FatalBoundary extends Component<{ children: ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className="grid min-h-full place-items-center px-6">
        <div className="max-w-[520px] text-center">
          <h1 className="text-subtitle font-bold">The dashboard crashed</h1>
          <p className="mt-2 text-body text-muted">{this.state.error.message}</p>
          <button
            onClick={() => window.location.reload()}
            className="mt-5 inline-flex h-8 items-center rounded-lg bg-accent px-3 text-body font-semibold text-[var(--color-accent-ink)]"
          >
            reload
          </button>
        </div>
      </div>
    );
  }
}

/** Route chunk fallback. A chunk that never resolves must not trap the tab on one word. */
export function RouteLoading() {
  const [slow, setSlow] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setSlow(true), 8_000);
    return () => window.clearTimeout(timer);
  }, []);
  return (
    <div className="mx-auto w-full max-w-[1160px]" role="status" aria-live="polite">
      <span className="sr-only">Loading page…</span>
      <div aria-hidden className="animate-pulse space-y-5">
        <div>
          <div className="h-8 w-44 rounded-md bg-[var(--color-surface-3)]" />
          <div className="mt-3 h-4 w-80 max-w-full rounded bg-[var(--color-surface-3)]" />
        </div>
        <div className="grid gap-px overflow-hidden rounded-[var(--radius-card)] border border-line bg-[var(--color-line)] sm:grid-cols-2 xl:grid-cols-4">
          {Array.from({ length: 4 }, (_, index) => (
            <div key={index} className="bg-surface px-4 py-4 sm:px-6 sm:py-5">
              <div className="h-3 w-20 rounded bg-[var(--color-surface-3)]" />
              <div className="mt-3 h-8 w-28 rounded bg-[var(--color-surface-3)]" />
              <div className="mt-3 h-3 w-32 rounded bg-[var(--color-surface-3)]" />
            </div>
          ))}
        </div>
        <div className="rounded-[var(--radius-card)] border border-line bg-surface p-4 sm:p-5">
          <div className="h-4 w-32 rounded bg-[var(--color-surface-3)]" />
          <div className="mt-4 h-[220px] rounded bg-[var(--color-surface-3)]" />
        </div>
      </div>
      {slow ? (
        <p className="mt-4 text-small text-faint">
          This is taking longer than expected.{" "}
          <button
            type="button"
            onClick={() => window.location.reload()}
            className="underline underline-offset-2 hover:text-fg"
          >
            Reload the dashboard
          </button>
          .
        </p>
      ) : null}
    </div>
  );
}
