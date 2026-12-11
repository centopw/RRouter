import { useState } from "react";
import { Link } from "react-router-dom";
import { CaretDown, CaretRight } from "@phosphor-icons/react";
import { useRequestCapture, type RequestCapture } from "../lib/queries";
import { ErrorNote, cx } from "./ui";

export type CapturePayload = RequestCapture;
export type CapturePart = "request" | "response";

export function useCaptureText(requestId: string | null, part: CapturePart): string {
  const query = useRequestCapture(requestId);
  const payload = query.data;
  if (!payload?.captured) return "";
  const text = part === "request" ? payload.request_body : payload.response_body;
  return text ?? "";
}

export function CaptureViewer({
  requestId,
  className,
  part = "both",
}: {
  requestId: string | null;
  className?: string;
  part?: CapturePart | "both";
}) {
  const query = useRequestCapture(requestId);

  if (!requestId) return null;

  if (query.isPending) {
    return (
      <div aria-label="captured bodies" className={cx("space-y-3", className)}>
        <div
          aria-hidden
          className="h-20 animate-pulse rounded-xl border border-bgw-border bg-bgw-elevated"
        />
        {part === "both" ? (
          <div
            aria-hidden
            className="h-20 animate-pulse rounded-xl border border-bgw-border bg-bgw-elevated"
          />
        ) : null}
      </div>
    );
  }

  if (query.isError) {
    return (
      <div className={className}>
        <ErrorNote
          error={query.error}
          title="Captured bodies"
          onRetry={() => void query.refetch()}
        />
      </div>
    );
  }

  const payload = query.data;
  if (!payload) return null;

  if (!payload.captured) {
    return (
      <section
        aria-label="captured bodies"
        className={cx(
          "rounded-xl border border-bgw-border bg-bgw-elevated px-4 py-4",
          className,
        )}
      >
        <p className="text-sm font-semibold text-bgw-ink">No bodies were captured for this request</p>
        <p className="mt-1 max-w-[62ch] text-xs leading-relaxed text-bgw-muted">
          {payload.enabled
            ? "Request capture was off when this request ran. It is on now, so requests made from now on are stored."
            : "Request capture is off. Turn it on to store request and response bodies on this gateway."}
        </p>
        <Link
          to="/settings/runtime"
          className="mt-3 inline-flex items-center gap-1 text-xs font-semibold text-bgw-primary transition-colors hover:text-bgw-primary-hover"
        >
          <span>Open Settings › Runtime</span>
          <CaretRight size={13} />
        </Link>
      </section>
    );
  }

  const headers = Object.entries(payload.request_headers ?? {});

  return (
    <section aria-label="captured bodies" className={cx("space-y-3", className)}>
      {part !== "response" ? (
        <BodyBlock
          label="Request"
          text={payload.request_body ?? ""}
          bytes={payload.request_bytes}
          truncated={payload.request_truncated}
        />
      ) : null}
      {part !== "request" ? (
        payload.response_body == null ? (
          <div className="rounded-xl border border-bgw-border bg-bgw-elevated px-4 py-3">
            <p className="text-xs font-semibold text-bgw-ink">No response body was recorded</p>
            <p className="mt-1 text-xs leading-relaxed text-bgw-muted">
              The client disconnected before it finished, or the request failed before a body was
              sent.
            </p>
          </div>
        ) : (
          <BodyBlock
            label="Response"
            text={payload.response_body}
            bytes={payload.response_bytes}
            truncated={payload.response_truncated}
          />
        )
      ) : null}
      {part !== "response" && headers.length > 0 ? <HeadersBlock headers={headers} /> : null}
    </section>
  );
}

function HeadersBlock({ headers }: { headers: Array<[string, string]> }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="overflow-hidden rounded-xl border border-bgw-border bg-bgw-elevated">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        className="flex w-full items-center justify-between gap-2 px-3 py-2 text-left text-xs font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle"
      >
        <span>Request headers · {headers.length}</span>
        {open ? <CaretDown size={13} /> : <CaretRight size={13} />}
      </button>
      {open ? (
        <dl className="grid gap-x-4 gap-y-1 border-t border-bgw-border px-3 py-2 font-mono text-[11px] sm:grid-cols-[minmax(0,14rem)_1fr]">
          {headers.map(([name, value]) => (
            <div key={name} className="contents">
              <dt className="min-w-0 truncate text-bgw-muted" title={name}>
                {name}
              </dt>
              <dd className="min-w-0 truncate text-bgw-ink" title={value}>
                {value}
              </dd>
            </div>
          ))}
        </dl>
      ) : null}
    </div>
  );
}

function BodyBlock({
  label,
  text,
  bytes,
  truncated,
}: {
  label: string;
  text: string;
  bytes?: number;
  truncated?: boolean;
}) {
  const shown = prettyJson(text);
  const empty = text.length === 0;
  return (
    <div className="overflow-hidden rounded-xl border border-bgw-border bg-bgw-elevated">
      <div className="flex min-w-0 items-center justify-between gap-3 border-b border-bgw-border px-3 py-2">
        <div className="flex min-w-0 items-baseline gap-2">
          <span className="text-xs font-semibold text-bgw-ink">{label}</span>
          <span className="font-mono text-[11px] tabular-nums text-bgw-muted">
            {bytesLabel(bytes)}
            {truncated ? " · truncated" : ""}
          </span>
        </div>
      </div>
      {empty ? (
        <p className="px-3 py-3 text-xs text-bgw-muted">(empty body)</p>
      ) : (
        <pre className="max-h-[26rem] overflow-auto whitespace-pre-wrap break-words p-4 font-mono text-xs leading-relaxed text-bgw-ink">
          {shown}
        </pre>
      )}
    </div>
  );
}

function bytesLabel(bytes: number | undefined): string {
  if (bytes === undefined) return "";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function prettyJson(text: string): string {
  if (!text) return text;
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}
