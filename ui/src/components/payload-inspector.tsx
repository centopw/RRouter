import { useMemo, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { CaretDown, CaretRight } from "@phosphor-icons/react";
import { useRequestCapture, type RequestAnatomy } from "../lib/queries";
import { CAPTURE_MISSING_BODY } from "./capture-viewer";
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

export function resolveDialect(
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

export function CaptureGap({ title, body }: { title: string; body: string }) {
  return (
    <div className="flex flex-col items-start gap-2 rounded-xl bg-surface-3 px-4 py-4">
      <p className="text-body font-semibold text-fg">{title}</p>
      <p className="max-w-[62ch] text-small leading-relaxed text-muted">{body}</p>
      <Link
        to="/settings/runtime"
        className="inline-flex max-sm:min-h-11 items-center gap-1 text-small font-semibold text-accent transition-colors hover:text-accent-hover"
      >
        <span>Open Settings › Runtime</span>
        <CaretRight size={13} />
      </Link>
    </div>
  );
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
      className="rounded-xl bg-warn-tint px-3 py-2 text-small leading-relaxed text-warn-ink"
    >
      <span className="font-semibold">Truncated capture:</span> showing first{" "}
      {bytesLabel(kept)} of {full === null ? "the request" : bytesLabel(full)}. The
      gateway stores at most 64 KB per body; sections below are parsed from what was kept.
    </div>
  );
}

function CaptureLoading({ rows = 1 }: { rows?: number }) {
  return (
    <div className="space-y-3">
      {Array.from({ length: rows }, (_, index) => (
        <div
          key={index}
          aria-hidden
          className="h-20 animate-pulse rounded-xl bg-surface-3"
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
    <div className="overflow-hidden rounded-xl bg-surface-3">
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        className="flex w-full max-sm:min-h-11 items-center justify-between gap-3 px-3 py-2 text-left text-small font-medium text-fg transition-colors hover:bg-row-hover"
      >
        <span className="flex min-w-0 items-baseline gap-2">
          <span className="font-semibold">{title}</span>
          {meta ? <span className="text-small tabular-nums text-muted">{meta}</span> : null}
        </span>
        {open ? <CaretDown size={13} className="shrink-0" /> : <CaretRight size={13} className="shrink-0" />}
      </button>
      {open ? <div>{children}</div> : preview}
    </div>
  );
}

function LongText({ text, limit = 1600 }: { text: string; limit?: number }) {
  const [open, setOpen] = useState(false);
  if (text.length === 0) return null;
  const clipped = open || text.length <= limit ? text : `${text.slice(0, limit)}…`;
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <pre className="max-w-full overflow-x-auto whitespace-pre-wrap break-words font-mono text-small leading-relaxed text-fg">
        {clipped}
      </pre>
      {text.length > limit ? (
        <button
          type="button"
          onClick={() => setOpen((value) => !value)}
          className="w-fit text-small font-semibold text-accent transition-colors hover:text-accent-hover"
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
  user: "bg-selected text-accent",
  assistant: "bg-pos-tint text-pos-ink",
  tool: "bg-warn-tint text-warn-ink",
  other: "bg-surface text-muted",
};

function RoleTurn({ turn }: { turn: PayloadTurn }) {
  const badge = ROLE_STYLE[turn.role] ?? ROLE_STYLE.other;
  return (
    <article aria-label={`${turn.role} message`} className="flex flex-col gap-2">
      <div className="flex items-center gap-2">
        <span
          className={cx(
            "rounded-full px-2 py-0.5 text-small font-semibold",
            badge,
          )}
        >
          {turn.role}
        </span>
      </div>
      <div className="flex flex-col gap-2 pl-1">
        {turn.parts.length === 0 ? (
          <p className="text-small italic text-muted">(empty)</p>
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
      <span className="inline-flex w-fit items-center gap-1 rounded-full bg-surface-3 px-2 py-0.5 font-mono text-small text-muted">
        {part.kind}
        <span className="text-fg">{part.label.split("·").slice(1).join("·").trim() || part.label}</span>
      </span>
    );
  }
  if (part.kind === "tool_call") {
    return (
      <div className="rounded-xl bg-surface-3 p-2.5">
        <div className="flex flex-wrap items-baseline gap-2">
          <span className="text-small text-muted">call</span>
          <span className="break-all font-mono text-small font-semibold text-fg">{part.name}</span>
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
      <div className="rounded-xl bg-surface-3 p-2.5">
        <div className="flex flex-wrap items-baseline gap-2">
          <span className="text-small text-muted">result</span>
          <span className="break-all font-mono text-small font-semibold text-fg">
            {part.name ?? "unknown tool"}
          </span>
          <span className="text-small tabular-nums text-muted">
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
    <pre className="max-w-full overflow-x-auto whitespace-pre-wrap break-words font-mono text-small leading-relaxed text-muted">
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
      <div className="flex flex-col gap-3 px-3 pb-3">
        {groups.map((group) => (
          <ToolGroup key={group.name} group={group} />
        ))}
      </div>
    </SectionToggle>
  );
}

function ToolGroup({ group }: { group: PayloadToolGroup }) {
  return (
    <section className="flex flex-col gap-1.5" aria-label={`${group.name} tools`}>
      <div className="flex items-center justify-between gap-2">
        <span className="font-mono text-small font-semibold text-fg">
          {group.name === "builtin" ? "Built-in" : group.name}
        </span>
        <span className="text-small tabular-nums text-muted">
          {group.tools.length} {group.tools.length === 1 ? "tool" : "tools"} · {bytesLabel(group.bytes)}
        </span>
      </div>
      <ul className="flex flex-col gap-1">
        {group.tools.map((tool) => {
          const first = tool.description.split("\n")[0]?.trim() ?? "";
          return (
            <li key={tool.name} className="flex flex-col gap-0.5">
              <div className="flex items-baseline justify-between gap-2">
                <span className="min-w-0 break-all font-mono text-small text-fg">{tool.name}</span>
                <span className="shrink-0 text-small tabular-nums text-muted">
                  {bytesLabel(tool.bytes)}
                </span>
              </div>
              {first ? (
                <span className="truncate text-small text-muted" title={tool.description}>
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
        <pre className="max-h-24 overflow-hidden whitespace-pre-wrap break-words px-3 pb-2 font-mono text-small leading-relaxed text-muted">
          {preview}
          {more}
        </pre>
      }
    >
      <div className="px-3 pb-3">
        <LongText text={text} />
      </div>
    </SectionToggle>
  );
}

function HeaderLine({ fields }: { fields: Array<{ label: string; value: string }> }) {
  if (fields.length === 0) return null;
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 rounded-xl bg-surface-3 px-3 py-2 font-mono text-small">
      {fields.map((field) => (
        <span key={field.label} className="flex items-baseline gap-1.5">
          <span className="text-muted">{field.label}</span>
          <span className="font-semibold text-fg">{field.value}</span>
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
        <span className="text-small text-muted">
          {rawMode ? "Raw capture" : "Parsed view"}
        </span>
        <div
          role="group"
          aria-label="Payload view"
          className="inline-flex items-center gap-0.5 rounded-full bg-surface-3 p-0.5 text-small font-medium"
        >
          <button
            type="button"
            aria-pressed={!rawMode}
            onClick={() => setRawMode(false)}
            className={cx(
              "rounded-full px-2.5 max-sm:px-3.5 py-0.5 max-sm:min-h-11 transition-colors",
              rawMode ? "text-muted hover:text-fg" : "bg-surface font-semibold text-fg",
            )}
          >
            Structured
          </button>
          <button
            type="button"
            aria-pressed={rawMode}
            onClick={() => setRawMode(true)}
            className={cx(
              "rounded-full px-2.5 max-sm:px-3.5 py-0.5 max-sm:min-h-11 transition-colors",
              rawMode ? "bg-surface font-semibold text-fg" : "text-muted hover:text-fg",
            )}
          >
            {label}
          </button>
        </div>
      </div>
      {rawMode ? (
        <pre className="max-h-[32rem] overflow-auto whitespace-pre-wrap break-words rounded-xl bg-surface-3 p-4 font-mono text-small leading-relaxed text-fg">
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
      className="flex flex-col gap-3 rounded-xl bg-surface-3 p-4"
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <div className="flex flex-wrap items-baseline gap-2">
          <h3 className="text-body font-bold text-fg">Context</h3>
          <span className="font-mono text-small text-muted">
            {tokensLabel(model.estimate)} estimated · {bytesLabel(model.totalBytes)} full request
          </span>
        </div>
        {model.window ? (
          <span className="rounded-full bg-surface px-2 py-0.5 font-mono text-small text-muted">
            {shareLabel(model.window.percent)} of {compact(model.window.tokens)} window
          </span>
        ) : null}
      </div>

      <div
        role="img"
        aria-label={`Context breakdown by estimated tokens: ${model.slices
          .map((slice) => `${slice.label} ${shareLabel(slice.share)}`)
          .join(", ")}`}
        className="flex h-3 w-full overflow-hidden rounded-full bg-surface"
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

      <ul role="list" className="grid grid-cols-1 gap-x-4 gap-y-1.5 text-small sm:grid-cols-2">
        {model.slices.map((slice) => (
          <li key={slice.key} className="flex items-center justify-between gap-2">
            <span className="flex min-w-0 items-center gap-2">
              <span
                aria-hidden
                className="h-2.5 w-2.5 shrink-0 rounded-full"
                style={{ backgroundColor: slice.color }}
              />
              <span className="truncate text-muted">{slice.label}</span>
            </span>
            <span className="shrink-0 font-mono tabular-nums text-fg">
              {tokensLabel(slice.tokens)}
              <span className="ml-1.5 text-muted">{shareLabel(slice.share)}</span>
            </span>
          </li>
        ))}
      </ul>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-small">
        <span className="font-mono text-muted">
          estimate <span className="font-semibold text-fg">{tokensLabel(model.estimate)}</span>
        </span>
        {model.actual ? (
          <span className="font-mono text-muted">
            actual input{" "}
            <span className="font-semibold text-fg">{model.actual.input.toLocaleString()}</span>
            {model.actual.cached !== null && model.actual.cached > 0 ? (
              <span> · cached read {model.actual.cached.toLocaleString()}</span>
            ) : null}
          </span>
        ) : null}
        {model.toolsLargest ? (
          <span className="rounded-full bg-warn-tint px-2 py-0.5 font-medium text-warn-ink">
            Tool definitions are the largest share ({shareLabel(model.toolShare)})
          </span>
        ) : null}
      </div>

      {model.toolGroups.length > 0 ? (
        <div className="flex flex-col gap-2 pt-1">
          <div className="flex items-center justify-between gap-2">
            <span className="text-small font-semibold text-fg">Tool definitions</span>
            <span className="font-mono text-small text-muted">by estimated tokens</span>
          </div>
          <table className="w-full text-small">
            <thead>
              <tr className="text-left text-muted">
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
      <tr>
        <td className="px-2 py-1.5">
          <button
            type="button"
            aria-expanded={open}
            onClick={onToggle}
            className="flex w-full items-center gap-1.5 text-left font-medium text-fg"
          >
            {open ? <CaretDown size={11} /> : <CaretRight size={11} />}
            <span className="truncate">{group.label}</span>
          </button>
        </td>
        <td className="px-2 py-1.5 text-right font-mono tabular-nums text-muted">
          {group.count}
        </td>
        <td
          className={cx(
            "px-2 py-1.5 text-right font-mono tabular-nums",
            group.calls !== null && group.calls > 0 ? "text-fg" : "text-muted",
          )}
        >
          {callsLabel(group.calls)}
        </td>
        <td className="px-2 py-1.5 text-right font-mono tabular-nums text-fg">
          {compact(group.tokens)}
        </td>
        <td className="px-2 py-1.5 text-right font-mono tabular-nums text-muted">
          {shareLabel(group.share)}
        </td>
      </tr>
      {open && group.top.length > 0 ? (
        <tr>
          <td colSpan={5} className="px-2 pb-1.5">
            <ul role="list" className="flex flex-col gap-0.5">
              {group.top.map((tool) => (
                <li key={tool.name} className="flex items-baseline justify-between gap-2">
                  <span className="min-w-0 break-all font-mono text-small text-muted">
                    {tool.name}
                  </span>
                  <span className="shrink-0 text-small tabular-nums text-muted">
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
      <dl className="grid gap-x-4 gap-y-1 px-3 pb-2 font-mono text-small sm:grid-cols-[minmax(0,14rem)_1fr]">
        {headers.map(([name, value]) => (
          <div key={name} className="contents">
            <dt className="min-w-0 truncate text-muted" title={name}>
              {name}
            </dt>
            <dd className="min-w-0 truncate text-fg" title={value}>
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
    <p className="rounded-xl bg-surface-3 px-3 py-2 text-small text-muted">
      Context breakdown is unavailable for this capture: it predates context anatomy or the body
      could not be parsed. The structured body below is still shown.
    </p>
  );
}

function CaptureOff() {
  return <CaptureGap title="No bodies are stored for this request" body={CAPTURE_MISSING_BODY} />;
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
  if (!captured.captured) return <CaptureOff />;

  if (body.trim() === "") {
    return (
      <CaptureGap
        title="The request body was stored empty"
        body="Capture stored an empty request body: the request carried no body when it was captured."
      />
    );
  }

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
              <div className="flex flex-col gap-4">
                {doc.turns.length === 0 ? (
                  <p className="text-small text-muted">No conversation turns could be parsed.</p>
                ) : (
                  doc.turns.map((turn, index) => <RoleTurn key={index} turn={turn} />)
                )}
              </div>
            </>
          ) : (
            <div className="flex flex-col gap-2">
              <p className="text-small text-muted">
                Body is not parseable as a known request dialect. Showing it verbatim.
              </p>
              <pre className="max-h-[32rem] overflow-auto whitespace-pre-wrap break-words rounded-xl bg-surface-3 p-4 font-mono text-small leading-relaxed text-fg">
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
        className="break-words rounded-xl bg-neg-tint px-3 py-2 text-small leading-relaxed text-neg-ink"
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
      <div className="flex flex-col gap-3">
        {doc.blocks.length === 0 ? (
          <p className="text-small text-muted">No assistant content could be parsed.</p>
        ) : (
          doc.blocks.map((part, index) => <PartView key={index} part={part} />)
        )}
      </div>
      {doc.usage.length > 0 ? (
        <dl className="grid grid-cols-2 gap-x-4 gap-y-2 text-small sm:grid-cols-4">
          {doc.usage.map((field) => (
            <div key={field.label} className="flex flex-col gap-0.5">
              <dt className="text-muted">{field.label}</dt>
              <dd className="font-mono font-semibold tabular-nums text-fg">{field.value}</dd>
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
  if (!captured.captured) return <CaptureOff />;

  if (captured.response_body == null) {
    return (
      <CaptureGap
        title="No response body was recorded"
        body="The client disconnected before it finished, or the request failed before a body was sent."
      />
    );
  }

  if (body.trim() === "") {
    return (
      <CaptureGap
        title="The response body was stored empty"
        body="Capture stored an empty response body: nothing came back on the wire for this request."
      />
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
            <p className="text-small text-muted">
              Response is not parseable as a known dialect. Showing it verbatim.
            </p>
            <pre className="max-h-[32rem] overflow-auto whitespace-pre-wrap break-words rounded-xl bg-surface-3 p-4 font-mono text-small leading-relaxed text-fg">
              {body}
            </pre>
          </div>
        )}
      </RawToggle>
    </div>
  );
}
