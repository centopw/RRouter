import { useMemo, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { CaretDown, CaretRight } from "@phosphor-icons/react";
import { useRequestCapture, type RequestAnatomy } from "../lib/queries";
import { ErrorNote, cx } from "./ui";
import { compact } from "../lib/format";
import {
  callsLabel,
  contextModel,
  shareLabel,
  tokensLabel,
  type ContextModel,
} from "../lib/anatomy-model";
import {
  parsePayload,
  parseResponse,
  type PayloadDialect,
  type PayloadPart,
  type PayloadToolGroup,
  type PayloadTurn,
  type ResponseDoc,
} from "../lib/payload-model";

export type DialectHint = PayloadDialect;

const KNOWN_DIALECTS: ReadonlyArray<PayloadDialect> = [
  "openai_chat",
  "openai_responses",
  "anthropic_messages",
];

function dialectFrom(value: string | undefined | null): PayloadDialect | null {
  return KNOWN_DIALECTS.includes(value as PayloadDialect) ? (value as PayloadDialect) : null;
}

function dialectFromEndpoint(endpoint: string | undefined): PayloadDialect | null {
  if (!endpoint) return null;
  if (endpoint.includes("/v1/responses")) return "openai_responses";
  if (endpoint.includes("/v1/messages")) return "anthropic_messages";
  if (endpoint.includes("/v1/chat/completions")) return "openai_chat";
  return null;
}

function resolveDialect(
  anatomy: RequestAnatomy | null | undefined,
  endpoint: string | undefined,
): PayloadDialect {
  return dialectFrom(anatomy?.dialect) ?? dialectFromEndpoint(endpoint) ?? "unknown";
}

function bytesLabel(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function TruncationNotice({
  kept,
  total,
}: {
  kept: number;
  total: number | undefined;
}) {
  const full = total && total > kept ? total : null;
  return (
    <div
      role="status"
      className="rounded-xl border border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] px-3 py-2 text-xs leading-relaxed text-[var(--color-warn-ink)]"
    >
      <span className="font-semibold">Truncated capture:</span> showing first{" "}
      {bytesLabel(kept)} of {full === null ? "the request" : bytesLabel(full)}. The
      gateway stores at most 64 KB per body; sections below are parsed from what was kept.
    </div>
  );
}

function NoBodies({ enabled }: { enabled: boolean }) {
  return (
    <section className="rounded-xl border border-bgw-border bg-bgw-elevated px-4 py-4">
      <p className="text-sm font-semibold text-bgw-ink">No bodies were captured for this request</p>
      <p className="mt-1 max-w-[62ch] text-xs leading-relaxed text-bgw-muted">
        {enabled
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

function CaptureLoading({ rows = 1 }: { rows?: number }) {
  return (
    <div className="space-y-3">
      {Array.from({ length: rows }, (_, index) => (
        <div
          key={index}
          aria-hidden
          className="h-20 animate-pulse rounded-xl border border-bgw-border bg-bgw-elevated"
        />
      ))}
    </div>
  );
}

function SectionToggle({
  title,
  meta,
  open,
  onToggle,
  children,
  preview,
}: {
  title: string;
  meta?: ReactNode;
  open: boolean;
  onToggle: () => void;
  children: ReactNode;
  preview?: ReactNode;
}) {
  return (
    <div className="overflow-hidden rounded-xl border border-bgw-border bg-bgw-elevated">
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        className="flex w-full items-center justify-between gap-3 px-3 py-2 text-left text-xs font-medium text-bgw-ink transition-colors hover:bg-bgw-subtle"
      >
        <span className="flex min-w-0 items-baseline gap-2">
          <span className="font-semibold">{title}</span>
          {meta ? <span className="font-mono text-[11px] tabular-nums text-bgw-muted">{meta}</span> : null}
        </span>
        {open ? <CaretDown size={13} className="shrink-0" /> : <CaretRight size={13} className="shrink-0" />}
      </button>
      {open ? <div className="border-t border-bgw-border">{children}</div> : preview}
    </div>
  );
}

function LongText({ text, limit = 1600 }: { text: string; limit?: number }) {
  const [open, setOpen] = useState(false);
  if (text.length === 0) return null;
  const clipped = open || text.length <= limit ? text : `${text.slice(0, limit)}…`;
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <pre className="max-w-full overflow-x-auto whitespace-pre-wrap break-words font-mono text-xs leading-relaxed text-bgw-ink">
        {clipped}
      </pre>
      {text.length > limit ? (
        <button
          type="button"
          onClick={() => setOpen((value) => !value)}
          className="w-fit text-[11px] font-semibold text-bgw-primary transition-colors hover:text-bgw-primary-hover"
        >
          {open ? "Show less" : `Show more (${compact(text.length)} chars)`}
        </button>
      ) : null}
    </div>
  );
}

function partSize(part: PayloadPart): number {
  switch (part.kind) {
    case "text":
      return part.text.length;
    case "tool_call":
      return part.name.length + part.arguments.length;
    case "tool_result":
      return part.text.length;
    case "data":
      return part.json.length;
    default:
      return 0;
  }
}

const ROLE_STYLE: Record<string, string> = {
  user: "border-bgw-primary/30 bg-bgw-primary-soft text-bgw-primary",
  assistant: "border-bgw-sage/30 bg-bgw-sage-soft text-bgw-sage",
  tool: "border-bgw-amber/30 bg-bgw-amber-soft text-bgw-amber",
  other: "border-bgw-border bg-bgw-subtle text-bgw-muted",
};

function RoleTurn({ turn }: { turn: PayloadTurn }) {
  const badge = ROLE_STYLE[turn.role] ?? ROLE_STYLE.other;
  return (
    <article aria-label={`${turn.role} message`} className="flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <span
          className={cx(
            "rounded border px-2 py-0.5 font-mono text-[10px] font-semibold uppercase tracking-wide",
            badge,
          )}
        >
          {turn.role}
        </span>
      </div>
      <div className="flex flex-col gap-2 pl-1">
        {turn.parts.length === 0 ? (
          <p className="text-[11px] italic text-bgw-muted">(empty)</p>
        ) : (
          turn.parts.map((part, index) => <PartView key={index} part={part} />)
        )}
      </div>
    </article>
  );
}

function PartView({ part }: { part: PayloadPart }) {
  if (part.kind === "text") {
    return <LongText text={part.text} />;
  }
  if (part.kind === "image" || part.kind === "file") {
    return (
      <span className="inline-flex w-fit items-center gap-1 rounded border border-bgw-border bg-bgw-subtle px-2 py-0.5 font-mono text-[10px] text-bgw-muted">
        {part.kind}
        <span className="text-bgw-ink">{part.label.split("·").slice(1).join("·").trim() || part.label}</span>
      </span>
    );
  }
  if (part.kind === "tool_call") {
    return (
      <div className="rounded-lg border border-bgw-border bg-bgw-surface p-2.5">
        <div className="flex flex-wrap items-baseline gap-2">
          <span className="font-mono text-[10px] uppercase tracking-wide text-bgw-muted">call</span>
          <span className="break-all font-mono text-xs font-semibold text-bgw-ink">{part.name}</span>
        </div>
        {part.arguments ? (
          <div className="mt-1.5">
            <LongText text={part.arguments} limit={1000} />
          </div>
        ) : null}
      </div>
    );
  }
  if (part.kind === "tool_result") {
    return (
      <div className="rounded-lg border border-bgw-border bg-bgw-surface p-2.5">
        <div className="flex flex-wrap items-baseline gap-2">
          <span className="font-mono text-[10px] uppercase tracking-wide text-bgw-muted">result</span>
          <span className="break-all font-mono text-xs font-semibold text-bgw-ink">
            {part.name ?? "unknown tool"}
          </span>
          <span className="font-mono text-[10px] tabular-nums text-bgw-muted">
            {compact(partSize(part))} chars
          </span>
        </div>
        <div className="mt-1.5">
          <LongText text={part.text} limit={1200} />
        </div>
      </div>
    );
  }
  return (
    <pre className="max-w-full overflow-x-auto whitespace-pre-wrap break-words font-mono text-[11px] leading-relaxed text-bgw-muted">
      {part.json}
    </pre>
  );
}

function ToolList({ groups }: { groups: PayloadToolGroup[] }) {
  const [open, setOpen] = useState(false);
  if (groups.length === 0) return null;
  const toolCount = groups.reduce((sum, group) => sum + group.tools.length, 0);
  const bytes = groups.reduce((sum, group) => sum + group.bytes, 0);
  return (
    <SectionToggle
      title="Tools"
      meta={`${toolCount} · ${bytesLabel(bytes)}`}
      open={open}
      onToggle={() => setOpen((value) => !value)}
    >
      <div className="flex flex-col divide-y divide-bgw-border">
        {groups.map((group) => (
          <ToolGroup key={group.name} group={group} />
        ))}
      </div>
    </SectionToggle>
  );
}

function ToolGroup({ group }: { group: PayloadToolGroup }) {
  return (
    <section className="flex flex-col gap-1.5 px-3 py-2.5" aria-label={`${group.name} tools`}>
      <div className="flex items-center justify-between gap-2">
        <span className="font-mono text-xs font-semibold text-bgw-ink">
          {group.name === "builtin" ? "Built-in" : group.name}
        </span>
        <span className="font-mono text-[10px] tabular-nums text-bgw-muted">
          {group.tools.length} {group.tools.length === 1 ? "tool" : "tools"} · {bytesLabel(group.bytes)}
        </span>
      </div>
      <ul className="flex flex-col gap-1">
        {group.tools.map((tool) => {
          const first = tool.description.split("\n")[0]?.trim() ?? "";
          return (
            <li key={tool.name} className="flex flex-col gap-0.5">
              <div className="flex items-baseline justify-between gap-2">
                <span className="min-w-0 break-all font-mono text-[11px] text-bgw-ink">{tool.name}</span>
                <span className="shrink-0 font-mono text-[10px] tabular-nums text-bgw-muted">
                  {bytesLabel(tool.bytes)}
                </span>
              </div>
              {first ? (
                <span className="truncate text-[11px] text-bgw-muted" title={tool.description}>
                  {first}
                </span>
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function SystemBlock({ text, bytes }: { text: string; bytes: number }) {
  const [open, setOpen] = useState(false);
  const lines = text.split("\n").filter((line) => line.trim() !== "");
  const preview = lines.slice(0, 3).join("\n");
  const more = lines.length > 3 ? `\n… ${lines.length - 3} more lines` : "";
  return (
    <SectionToggle
      title="System & instructions"
      meta={bytesLabel(bytes)}
      open={open}
      onToggle={() => setOpen((value) => !value)}
      preview={
        <pre className="max-h-24 overflow-hidden whitespace-pre-wrap break-words border-t border-bgw-border px-3 py-2 font-mono text-[11px] leading-relaxed text-bgw-muted">
          {preview}
          {more}
        </pre>
      }
    >
      <div className="px-3 py-2.5">
        <LongText text={text} />
      </div>
    </SectionToggle>
  );
}

function HeaderLine({ fields }: { fields: Array<{ label: string; value: string }> }) {
  if (fields.length === 0) return null;
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2 font-mono text-[11px]">
      {fields.map((field) => (
        <span key={field.label} className="flex items-baseline gap-1.5">
          <span className="text-bgw-muted">{field.label}</span>
          <span className="font-semibold text-bgw-ink">{field.value}</span>
        </span>
      ))}
    </div>
  );
}

function RawToggle({
  raw,
  label = "Raw JSON",
  children,
}: {
  raw: string;
  label?: string;
  children: ReactNode;
}) {
  const [rawMode, setRawMode] = useState(false);
  const pretty = useMemo(() => {
    const { text } = stripSuffix(raw);
    try {
      return JSON.stringify(JSON.parse(text), null, 2);
    } catch {
      return text;
    }
  }, [raw]);

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] text-bgw-muted">
          {rawMode ? "Raw capture" : "Parsed view"}
        </span>
        <div
          role="group"
          aria-label="Payload view"
          className="inline-flex items-center gap-1 rounded-lg border border-bgw-border bg-bgw-subtle p-0.5 text-[11px] font-medium"
        >
          <button
            type="button"
            aria-pressed={!rawMode}
            onClick={() => setRawMode(false)}
            className={cx(
              "rounded-md px-2 py-0.5 transition-colors",
              rawMode ? "text-bgw-muted hover:text-bgw-ink" : "bg-bgw-surface font-semibold text-bgw-ink shadow-sm",
            )}
          >
            Structured
          </button>
          <button
            type="button"
            aria-pressed={rawMode}
            onClick={() => setRawMode(true)}
            className={cx(
              "rounded-md px-2 py-0.5 transition-colors",
              rawMode ? "bg-bgw-surface font-semibold text-bgw-ink shadow-sm" : "text-bgw-muted hover:text-bgw-ink",
            )}
          >
            {label}
          </button>
        </div>
      </div>
      {rawMode ? (
        <pre className="max-h-[32rem] overflow-auto whitespace-pre-wrap break-words rounded-xl border border-bgw-border bg-bgw-elevated p-4 font-mono text-xs leading-relaxed text-bgw-ink">
          {pretty}
        </pre>
      ) : (
        children
      )}
    </div>
  );
}

function stripSuffix(text: string): { text: string } {
  const match = /\n\n\[captured body truncated: kept \d+ of \d+ bytes\]\s*$/.exec(text);
  return { text: match ? text.slice(0, match.index) : text };
}

export function ContextPanel({ model }: { model: ContextModel }) {
  const [openGroup, setOpenGroup] = useState<string | null>(null);
  return (
    <section
      aria-label="Context breakdown"
      className="flex flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-elevated p-4"
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <div className="flex flex-wrap items-baseline gap-2">
          <h3 className="text-sm font-bold text-bgw-ink">Context</h3>
          <span className="font-mono text-[11px] text-bgw-muted">
            {tokensLabel(model.estimate)} estimated · {bytesLabel(model.totalBytes)} full request
          </span>
        </div>
        {model.window ? (
          <span className="rounded border border-bgw-border bg-bgw-surface px-2 py-0.5 font-mono text-[10px] text-bgw-muted">
            {shareLabel(model.window.percent)} of {compact(model.window.tokens)} window
          </span>
        ) : null}
      </div>

      <div
        role="img"
        aria-label={`Context breakdown by estimated tokens: ${model.slices
          .map((slice) => `${slice.label} ${shareLabel(slice.share)}`)
          .join(", ")}`}
        className="flex h-3 w-full overflow-hidden rounded-full bg-bgw-subtle"
      >
        {model.slices.map((slice) => (
          <span
            key={slice.key}
            className="h-full min-w-[2px]"
            style={{ width: `${slice.share}%`, backgroundColor: slice.color }}
            title={`${slice.label} · ${tokensLabel(slice.tokens)} (${shareLabel(slice.share)})`}
          />
        ))}
      </div>

      <ul role="list" className="grid grid-cols-1 gap-x-4 gap-y-1.5 text-[11px] sm:grid-cols-2">
        {model.slices.map((slice) => (
          <li key={slice.key} className="flex items-center justify-between gap-2">
            <span className="flex min-w-0 items-center gap-2">
              <span
                aria-hidden
                className="h-2.5 w-2.5 shrink-0 rounded-full"
                style={{ backgroundColor: slice.color }}
              />
              <span className="truncate text-bgw-muted">{slice.label}</span>
            </span>
            <span className="shrink-0 font-mono tabular-nums text-bgw-ink">
              {tokensLabel(slice.tokens)}
              <span className="ml-1.5 text-bgw-muted">{shareLabel(slice.share)}</span>
            </span>
          </li>
        ))}
      </ul>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-bgw-border pt-2.5 text-[11px]">
        <span className="font-mono text-bgw-muted">
          estimate <span className="font-semibold text-bgw-ink">{tokensLabel(model.estimate)}</span>
        </span>
        {model.actual ? (
          <span className="font-mono text-bgw-muted">
            actual input{" "}
            <span className="font-semibold text-bgw-ink">{model.actual.input.toLocaleString()}</span>
            {model.actual.cached !== null && model.actual.cached > 0 ? (
              <span> · cached read {model.actual.cached.toLocaleString()}</span>
            ) : null}
          </span>
        ) : null}
        {model.toolsLargest ? (
          <span className="rounded border border-bgw-amber/40 bg-bgw-amber-soft px-2 py-0.5 font-medium text-bgw-amber">
            Tool definitions are the largest share ({shareLabel(model.toolShare)})
          </span>
        ) : null}
      </div>

      {model.toolGroups.length > 0 ? (
        <div className="flex flex-col gap-1.5 border-t border-bgw-border pt-3">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] font-semibold text-bgw-ink">Tool definitions</span>
            <span className="font-mono text-[10px] text-bgw-muted">by estimated tokens</span>
          </div>
          <div className="overflow-hidden rounded-lg border border-bgw-border">
            <table className="w-full border-collapse text-[11px]">
              <thead>
                <tr className="bg-bgw-subtle text-left text-bgw-muted">
                  <th className="px-2 py-1.5 font-medium">Group</th>
                  <th className="px-2 py-1.5 text-right font-medium">Tools</th>
                  <th className="px-2 py-1.5 text-right font-medium">Calls</th>
                  <th className="px-2 py-1.5 text-right font-medium">Tokens</th>
                  <th className="px-2 py-1.5 text-right font-medium">Share</th>
                </tr>
              </thead>
              <tbody>
                {model.toolGroups.map((group) => (
                  <ToolGroupRow
                    key={group.name}
                    group={group}
                    open={openGroup === group.name}
                    onToggle={() =>
                      setOpenGroup((current) => (current === group.name ? null : group.name))
                    }
                  />
                ))}
              </tbody>
            </table>
          </div>
        </div>
      ) : null}
    </section>
  );
}

function ToolGroupRow({
  group,
  open,
  onToggle,
}: {
  group: ContextModel["toolGroups"][number];
  open: boolean;
  onToggle: () => void;
}) {
  return (
    <>
      <tr className="border-t border-bgw-border">
        <td className="px-2 py-1.5">
          <button
            type="button"
            aria-expanded={open}
            onClick={onToggle}
            className="flex w-full items-center gap-1.5 text-left font-medium text-bgw-ink"
          >
            {open ? <CaretDown size={11} /> : <CaretRight size={11} />}
            <span className="truncate">{group.label}</span>
          </button>
        </td>
        <td className="px-2 py-1.5 text-right font-mono tabular-nums text-bgw-muted">
          {group.count}
        </td>
        <td
          className={cx(
            "px-2 py-1.5 text-right font-mono tabular-nums",
            group.calls !== null && group.calls > 0 ? "text-bgw-ink" : "text-bgw-muted",
          )}
        >
          {callsLabel(group.calls)}
        </td>
        <td className="px-2 py-1.5 text-right font-mono tabular-nums text-bgw-ink">
          {compact(group.tokens)}
        </td>
        <td className="px-2 py-1.5 text-right font-mono tabular-nums text-bgw-muted">
          {shareLabel(group.share)}
        </td>
      </tr>
      {open && group.top.length > 0 ? (
        <tr className="border-t border-bgw-border bg-bgw-surface">
          <td colSpan={5} className="px-2 py-1.5">
            <ul role="list" className="flex flex-col gap-0.5">
              {group.top.map((tool) => (
                <li key={tool.name} className="flex items-baseline justify-between gap-2">
                  <span className="min-w-0 break-all font-mono text-[10px] text-bgw-muted">
                    {tool.name}
                  </span>
                  <span className="shrink-0 font-mono text-[10px] tabular-nums text-bgw-muted">
                    {tokensLabel(tool.tokens)}
                  </span>
                </li>
              ))}
            </ul>
          </td>
        </tr>
      ) : null}
    </>
  );
}

function HeadersList({ headers }: { headers: Array<[string, string]> }) {
  const [open, setOpen] = useState(false);
  if (headers.length === 0) return null;
  return (
    <SectionToggle
      title="Request headers"
      meta={String(headers.length)}
      open={open}
      onToggle={() => setOpen((value) => !value)}
    >
      <dl className="grid gap-x-4 gap-y-1 px-3 py-2 font-mono text-[11px] sm:grid-cols-[minmax(0,14rem)_1fr]">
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
    </SectionToggle>
  );
}

function ContextUnavailable() {
  return (
    <p className="rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2 text-[11px] text-bgw-muted">
      Context breakdown is unavailable for this capture: it predates context anatomy or the body
      could not be parsed. The structured body below is still shown.
    </p>
  );
}

export function RequestPayloadPanel({
  requestId,
  endpoint,
  contextWindow,
  inputTokens,
  cachedTokens,
}: {
  requestId: string | null;
  endpoint: string | undefined;
  contextWindow: number | null;
  inputTokens: number | null;
  cachedTokens: number | null;
}) {
  const query = useRequestCapture(requestId);
  const captured = query.data;
  const body = captured?.request_body ?? "";
  const anatomy = captured?.request_anatomy ?? null;
  const dialect = resolveDialect(anatomy, endpoint);
  const doc = useMemo(
    () =>
      parsePayload(body, {
        dialectHint: dialect,
        truncated: Boolean(captured?.request_truncated),
      }),
    [body, dialect, captured?.request_truncated],
  );

  if (!requestId) return null;
  if (query.isPending) return <CaptureLoading />;
  if (query.isError) {
    return (
      <ErrorNote
        error={query.error}
        title="Request payload"
        onRetry={() => void query.refetch()}
      />
    );
  }
  if (!captured) return null;
  if (!captured.captured) return <NoBodies enabled={captured.enabled} />;

  const context = anatomy
    ? contextModel(anatomy, { contextWindow, inputTokens, cachedTokens })
    : null;
  const kept = body.length;

  return (
    <div className="flex flex-col gap-3">
      {context ? <ContextPanel model={context} /> : <ContextUnavailable />}

      {captured.request_truncated ? (
        <TruncationNotice kept={kept} total={captured.request_bytes} />
      ) : null}

      <RawToggle raw={body}>
        <div className="flex flex-col gap-3">
          {doc.parsed ? (
            <>
              <HeaderLine fields={doc.header} />
              {doc.system ? <SystemBlock text={doc.system.text} bytes={doc.system.bytes} /> : null}
              {doc.tools.length > 0 ? <ToolList groups={doc.tools} /> : null}
              <div className="flex flex-col gap-4 rounded-xl border border-bgw-border bg-bgw-surface p-3">
                {doc.turns.length === 0 ? (
                  <p className="text-xs text-bgw-muted">No conversation turns could be parsed.</p>
                ) : (
                  doc.turns.map((turn, index) => <RoleTurn key={index} turn={turn} />)
                )}
              </div>
            </>
          ) : (
            <div className="flex flex-col gap-2">
              <p className="text-[11px] text-bgw-muted">
                Body is not parseable as a known request dialect. Showing it verbatim.
              </p>
              <pre className="max-h-[32rem] overflow-auto whitespace-pre-wrap break-words rounded-xl border border-bgw-border bg-bgw-elevated p-4 font-mono text-xs leading-relaxed text-bgw-ink">
                {body}
              </pre>
            </div>
          )}
        </div>
      </RawToggle>

      <HeadersList headers={Object.entries(captured.request_headers ?? {})} />
    </div>
  );
}

function ResponseBody({ doc }: { doc: ResponseDoc }) {
  if (doc.error) {
    return (
      <div
        role="alert"
        className="break-words rounded-xl border border-[var(--color-neg-line)] bg-[var(--color-neg-tint)] px-3 py-2 text-xs leading-relaxed text-[var(--color-neg-ink)]"
      >
        {doc.error}
      </div>
    );
  }
  const meta: Array<{ label: string; value: string }> = [];
  if (doc.streamed) meta.push({ label: "Transport", value: "streamed" });
  if (doc.finish) meta.push({ label: "Finish", value: doc.finish });
  return (
    <div className="flex flex-col gap-3">
      <HeaderLine fields={meta} />
      <div className="flex flex-col gap-3 rounded-xl border border-bgw-border bg-bgw-surface p-3">
        {doc.blocks.length === 0 ? (
          <p className="text-xs text-bgw-muted">No assistant content could be parsed.</p>
        ) : (
          doc.blocks.map((part, index) => <PartView key={index} part={part} />)
        )}
      </div>
      {doc.usage.length > 0 ? (
        <dl className="grid grid-cols-2 gap-2 text-[11px] sm:grid-cols-4">
          {doc.usage.map((field) => (
            <div
              key={field.label}
              className="flex flex-col gap-0.5 rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 py-1.5"
            >
              <dt className="text-bgw-muted">{field.label}</dt>
              <dd className="font-mono font-semibold tabular-nums text-bgw-ink">{field.value}</dd>
            </div>
          ))}
        </dl>
      ) : null}
    </div>
  );
}

export function ResponsePayloadPanel({
  requestId,
  endpoint,
}: {
  requestId: string | null;
  endpoint: string | undefined;
}) {
  const query = useRequestCapture(requestId);
  const captured = query.data;
  const body = captured?.response_body ?? "";
  const anatomy = captured?.request_anatomy ?? null;
  const dialect = resolveDialect(anatomy, endpoint);
  const doc = useMemo(
    () =>
      parseResponse(body, {
        dialectHint: dialect,
        truncated: Boolean(captured?.response_truncated),
      }),
    [body, dialect, captured?.response_truncated],
  );

  if (!requestId) return null;
  if (query.isPending) return <CaptureLoading />;
  if (query.isError) {
    return (
      <ErrorNote
        error={query.error}
        title="Response body"
        onRetry={() => void query.refetch()}
      />
    );
  }
  if (!captured) return null;
  if (!captured.captured) return <NoBodies enabled={captured.enabled} />;

  if (captured.response_body == null) {
    return (
      <div className="rounded-xl border border-bgw-border bg-bgw-elevated px-4 py-3">
        <p className="text-xs font-semibold text-bgw-ink">No response body was recorded</p>
        <p className="mt-1 text-xs leading-relaxed text-bgw-muted">
          The client disconnected before it finished, or the request failed before a body was sent.
        </p>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-3">
      {captured.response_truncated ? (
        <TruncationNotice kept={body.length} total={captured.response_bytes} />
      ) : null}
      <RawToggle raw={body} label="Raw response">
        {doc.parsed ? (
          <ResponseBody doc={doc} />
        ) : (
          <div className="flex flex-col gap-2">
            <p className="text-[11px] text-bgw-muted">
              Response is not parseable as a known dialect. Showing it verbatim.
            </p>
            <pre className="max-h-[32rem] overflow-auto whitespace-pre-wrap break-words rounded-xl border border-bgw-border bg-bgw-elevated p-4 font-mono text-xs leading-relaxed text-bgw-ink">
              {body}
            </pre>
          </div>
        )}
      </RawToggle>
    </div>
  );
}
