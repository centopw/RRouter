import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { Badge, Button, Card, CardHeader, CopyButton, Field, Textarea, control, cx } from "../../components/ui";
import type { CapabilityName, CapabilityProvider } from "../../lib/queries";

const TRY_KEY_STORAGE = "rrouter:try-key";

type RunResult = {
  ok: boolean;
  status: number;
  latencyMs: number;
  requestId: string | null;
  text: string;
  error: string | null;
};

/** The model a tryout sends when the operator has not edited the field. */
function initialModel(
  capability: CapabilityName,
  row: CapabilityProvider,
  stored: string | null,
): string {
  if (capability === "search") return row.provider;
  // Rerank and embeddings take a real `provider/model` ref; the provider alone is not a
  // model the planner can resolve.
  if (stored && (stored === row.provider || stored.startsWith(`${row.provider}/`))) {
    return stored;
  }
  return `${row.provider}/`;
}

function splitLines(value: string): string[] {
  return value
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

function prettyBody(text: string): string {
  const trimmed = text.trim();
  if (trimmed === "") return "(empty response body)";
  try {
    return JSON.stringify(JSON.parse(trimmed), null, 2);
  } catch {
    return trimmed;
  }
}

/** The gateway's own error line, when the body carries one. */
function errorMessage(text: string): string | null {
  try {
    const parsed: unknown = JSON.parse(text);
    if (typeof parsed !== "object" || parsed === null) return null;
    const body = parsed as Record<string, unknown>;
    const error = body.error;
    if (typeof error === "string") return error;
    if (typeof error === "object" && error !== null) {
      const message = (error as Record<string, unknown>).message;
      if (typeof message === "string") return message;
    }
    for (const key of ["message", "detail", "reason"]) {
      const value = body[key];
      if (typeof value === "string") return value;
    }
    return null;
  } catch {
    return null;
  }
}

function readTryKey(): string {
  try {
    return window.sessionStorage.getItem(TRY_KEY_STORAGE) ?? "";
  } catch {
    return "";
  }
}

function storeTryKey(value: string): void {
  try {
    if (value) window.sessionStorage.setItem(TRY_KEY_STORAGE, value);
    else window.sessionStorage.removeItem(TRY_KEY_STORAGE);
  } catch {
    // Storage can be unavailable (private mode); the key simply is not persisted.
  }
}

function curlFor(path: string, body: Record<string, unknown>): string {
  const payload = JSON.stringify(body).replace(/'/g, `'\\''`);
  return `curl -sS ${window.location.origin}${path} \\
  -H "Authorization: Bearer $RROUTER_API_KEY" \\
  -H "Content-Type: application/json" \\
  -d '${payload}'`;
}

/**
 * Live example for one provider: builds the exact body `/v1` accepts and sends it with the
 * operator's gateway key. The key never leaves sessionStorage and is never logged or
 * copied into the curl snippet.
 */
export function Tryout({
  capability,
  endpoint,
  row,
  stored,
}: {
  capability: CapabilityName;
  endpoint: string;
  row: CapabilityProvider;
  stored: string | null;
}) {
  const path = endpoint.split(/\s+/)[1] ?? endpoint;
  const [key, setKey] = useState(readTryKey);
  const [model, setModel] = useState(() => initialModel(capability, row, stored));
  const [query, setQuery] = useState("");
  const [maxResults, setMaxResults] = useState("5");
  const [documents, setDocuments] = useState("");
  const [topN, setTopN] = useState("");
  const [input, setInput] = useState("");
  const [dimensions, setDimensions] = useState("");
  const [running, setRunning] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [result, setResult] = useState<RunResult | null>(null);

  const body = useMemo<Record<string, unknown> | null>(() => {
    const ref = model.trim();
    if (ref === "") return null;
    if (capability === "search") {
      const text = query.trim();
      if (text === "") return null;
      const out: Record<string, unknown> = { model: ref, query: text, search_type: "web" };
      const count = Number(maxResults);
      if (Number.isFinite(count) && count > 0) out.max_results = Math.floor(count);
      return out;
    }
    if (capability === "rerank") {
      const text = query.trim();
      const docs = splitLines(documents);
      if (text === "" || docs.length === 0) return null;
      const out: Record<string, unknown> = { model: ref, query: text, documents: docs };
      const n = Number(topN);
      if (topN.trim() !== "" && Number.isFinite(n) && n > 0) out.top_n = Math.floor(n);
      return out;
    }
    const text = input.trim();
    if (text === "") return null;
    const out: Record<string, unknown> = { model: ref, input };
    const d = Number(dimensions);
    if (dimensions.trim() !== "" && Number.isFinite(d) && d > 0) out.dimensions = Math.floor(d);
    return out;
  }, [capability, model, query, maxResults, documents, topN, input, dimensions]);

  const validate = (): string | null => {
    if (key.trim() === "") return "Add a gateway key. A /v1 request is refused without one.";
    const ref = model.trim();
    if (ref === "") return "Enter the model to send.";
    if (capability !== "search" && (!ref.includes("/") || ref.endsWith("/"))) {
      return "Rerank and embeddings need a full provider/model ref.";
    }
    if (capability !== "embeddings" && !query.trim()) return "Enter a query.";
    const count = capability === "search" ? maxResults : capability === "rerank" ? topN : dimensions;
    if (count.trim() && (!Number.isSafeInteger(Number(count)) || Number(count) < 1)) {
      return "Enter a positive whole number for the result count or dimensions.";
    }
    if (capability === "search" && Number(count) > 20) return "Max results must be between 1 and 20.";
    if (capability === "rerank" && splitLines(documents).length === 0) {
      return "Add at least one document, one per line.";
    }
    if (capability === "embeddings" && input.trim() === "") return "Enter the text to embed.";
    return null;
  };

  const run = async () => {
    const invalid = validate();
    if (invalid || body === null) {
      setProblem(invalid ?? "Complete the request first.");
      return;
    }
    setProblem(null);
    setRunning(true);
    const started = performance.now();
    try {
      const response = await fetch(path, {
        method: "POST",
        headers: {
          "content-type": "application/json",
          authorization: `Bearer ${key.trim()}`,
        },
        body: JSON.stringify(body),
      });
      const text = await response.text();
      setResult({
        ok: response.ok,
        status: response.status,
        latencyMs: Math.round(performance.now() - started),
        requestId: response.headers.get("x-request-id"),
        text: prettyBody(text),
        error: response.ok ? null : errorMessage(text),
      });
    } catch (e) {
      setResult({
        ok: false,
        status: 0,
        latencyMs: Math.round(performance.now() - started),
        requestId: null,
        text: e instanceof Error ? e.message : String(e),
        error: "The request did not reach the gateway.",
      });
    } finally {
      setRunning(false);
    }
  };

  return (
    <Card>
      <CardHeader
        title="Test a request"
        action={<span className="font-mono text-caption text-faint">{endpoint}</span>}
      />
      <div className="flex flex-col gap-3 px-5 pb-5">
        <Field
          label="Gateway key"
          hint={
            <>
              Create an inference key on{" "}
              <Link to="/access/keys" className="text-muted underline underline-offset-2 hover:text-fg">
                Keys
              </Link>
              . Stored in this tab only.
            </>
          }
        >
          <input
            type="password"
            value={key}
            autoComplete="off"
            spellCheck={false}
            placeholder="sk-rr-…"
            className={cx(control, "font-mono text-small")}
            onChange={(event) => {
              setKey(event.target.value);
              storeTryKey(event.target.value);
            }}
          />
        </Field>

        <Field
          label="Model"
          hint={
            capability === "search"
              ? "Use the provider ID for its default search model, or enter provider/model."
              : model.trim().endsWith("/")
                ? "Complete the model id after the provider prefix. The full provider/model ref is what the upstream receives."
                : "provider/model — the ref the gateway routes and the upstream receives."
          }
        >
          <input
            value={model}
            autoComplete="off"
            spellCheck={false}
            className={cx(control, "font-mono text-small")}
            onChange={(event) => setModel(event.target.value)}
          />
        </Field>

        {capability === "search" ? (
          <>
            <Field label="Query">
              <input
                value={query}
                autoComplete="off"
                placeholder="latest release notes for Bun"
                className={cx(control, "text-small")}
                onChange={(event) => setQuery(event.target.value)}
              />
            </Field>
              <Field label="Max results" hint="Enter 1–20, or leave blank for 5.">
                <input
                  type="number"
                  min={1}
                  max={20}
                  value={maxResults}
                  className={cx(control, "tnum text-small")}
                  onChange={(event) => setMaxResults(event.target.value)}
                />
              </Field>
          </>
        ) : null}

        {capability === "rerank" ? (
          <>
            <Field label="Query">
              <input
                value={query}
                autoComplete="off"
                placeholder="how do I reset my password?"
                className={cx(control, "text-small")}
                onChange={(event) => setQuery(event.target.value)}
              />
            </Field>
            <Field label="Documents" hint="One document per line. Blank lines are dropped.">
              <Textarea
                value={documents}
                rows={4}
                placeholder={"Reset your password from the sign-in page.\nContact support to recover an account."}
                className="font-mono text-small"
                onChange={setDocuments}
              />
            </Field>
            <Field label="Top N" optional hint="Leave blank to let the provider decide.">
              <input
                type="number"
                min={1}
                value={topN}
                className={cx(control, "tnum text-small")}
                onChange={(event) => setTopN(event.target.value)}
              />
            </Field>
          </>
        ) : null}

        {capability === "embeddings" ? (
          <>
            <Field label="Input" hint="The text is relayed to the provider unchanged.">
              <Textarea
                value={input}
                rows={3}
                placeholder="The quick brown fox jumps over the lazy dog."
                className="text-small"
                onChange={setInput}
              />
            </Field>
            <Field label="Dimensions" optional hint="Only sent when filled; the upstream must support it.">
              <input
                type="number"
                min={1}
                value={dimensions}
                className={cx(control, "tnum text-small")}
                onChange={(event) => setDimensions(event.target.value)}
              />
            </Field>
          </>
        ) : null}

        {problem ? (
          <p role="alert" className="text-small text-[var(--color-neg-ink)]">
            {problem}
          </p>
        ) : null}

        <div className="flex flex-wrap items-center gap-2">
          <Button variant="primary" loading={running} onClick={() => void run()}>
            Send request
          </Button>
          <CopyButton
            disabled={!body}
            value={body ? curlFor(path, body) : ""}
            label="Copy curl"
          />
          <span className="text-caption text-faint">The command reads $RROUTER_API_KEY.</span>
        </div>

        <div aria-live="polite">
          {result ? (
            <div className="flex flex-col gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <Badge tone={result.ok ? "pos" : "neg"}>
                  {result.status === 0 ? "No response" : `HTTP ${result.status}`}
                </Badge>
                <span className="tnum text-caption text-muted">{result.latencyMs} ms</span>
                {result.requestId ? (
                  <span className="min-w-0 truncate font-mono text-caption text-faint">
                    {result.requestId}
                  </span>
                ) : null}
              </div>
              {result.error ? (
                <p role="alert" className="text-small text-[var(--color-neg-ink)]">
                  {result.error}
                </p>
              ) : null}
              <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-[var(--radius-input)] border border-line bg-surface-2 p-3 text-caption leading-relaxed text-ink-soft">
                {result.text}
              </pre>
            </div>
          ) : (
            null
          )}
        </div>
      </div>
    </Card>
  );
}
