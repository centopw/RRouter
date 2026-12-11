import { useId, useMemo, useState, type ReactNode } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Check } from "@phosphor-icons/react";
import {
  siAlibabacloud,
  siAnthropic,
  siClaude,
  siCurl,
  siCursor,
  siGooglegemini,
  siGoogle,
  siOpenai,
  siWindsurf,
  siZedindustries,
} from "simple-icons";
import { Badge, Button, CopyButton, cx, PageHeader, Segmented, Select, useCopy } from "../components/ui";
import { ConnectionCard } from "../components/connection-card";
import { CreateKeyModal } from "../components/create-key-modal";
import { qk, useIsAdmin, useModels } from "../lib/queries";
import {
  CATEGORIES,
  CATEGORY_LABELS,
  defaultOs,
  OSES,
  OS_LABELS,
  PROTOCOL_LABELS,
  RECIPES,
  type Category,
  type OS,
  type Protocol,
  type Recipe,
} from "./quickstart/recipes";

const BRANDS: Record<Recipe["id"], { color: string; path?: string; letter?: string }> = {
  "claude-code": { color: "#D97757", path: siClaude.path },
  codex: { color: "#10A37F", path: siOpenai.path },
  omp: { color: "#C2410C", letter: "o" },
  opencode: { color: "#1D1B18", letter: "oc" },
  antigravity: { color: "#4285F4", path: siGoogle.path },
  "gemini-cli": { color: "#4285F4", path: siGooglegemini.path },
  "qwen-code": { color: "#FF6A00", path: siAlibabacloud.path },
  cursor: { color: "#0F0F0F", path: siCursor.path },
  windsurf: { color: "#09B6A2", path: siWindsurf.path },
  cline: { color: "#4F46E5", letter: "C" },
  "roo-code": { color: "#D9480F", letter: "R" },
  "kilo-code": { color: "#6366F1", letter: "K" },
  aider: { color: "#16A34A", letter: "a" },
  continue: { color: "#7C3AED", letter: "C" },
  zed: { color: "#084CCF", path: siZedindustries.path },
  "openai-sdk": { color: "#0A6E54", path: siOpenai.path },
  "anthropic-sdk": { color: "#D97757", path: siAnthropic.path },
  curl: { color: "#073551", path: siCurl.path },
  generic: { color: "#57534E", letter: "+" },
};

const ENDPOINTS: Array<[string, string]> = [
  ["/v1/chat/completions", "OpenAI Chat Completions"],
  ["/v1/responses", "OpenAI Responses"],
  ["/v1/messages", "Anthropic Messages"],
  ["/v1/responses/compact", "OpenAI server compaction"],
  ["/v1/models", "Models available to this key"],
];

function ToolLogo({ id, size = "md" }: { id: Recipe["id"]; size?: "md" | "lg" }) {
  const brand = BRANDS[id];
  const box = size === "lg" ? "size-11" : "size-9";
  const glyph = size === "lg" ? "size-6" : "size-5";
  return (
    <span
      aria-hidden
      className={cx("flex shrink-0 items-center justify-center rounded-xl", box)}
      style={{ backgroundColor: `${brand.color}1F` }}
    >
      {brand.path ? (
        <svg viewBox="0 0 24 24" className={glyph} fill={brand.color}>
          <path d={brand.path} />
        </svg>
      ) : (
        <span
          className={cx("font-black leading-none tracking-tight", size === "lg" ? "text-lg" : "text-sm")}
          style={{ color: brand.color }}
        >
          {brand.letter}
        </span>
      )}
    </span>
  );
}

function InlineCode({ text }: { text: string }) {
  return (
    <>
      {text.split(/(`[^`]+`)/g).map((part, index) =>
        part.startsWith("`") && part.endsWith("`") ? (
          <code
            key={index}
            className="rounded-[var(--radius-xs)] bg-bgw-subtle px-1 py-0.5 font-mono text-[11px] text-bgw-ink"
          >
            {part.slice(1, -1)}
          </code>
        ) : (
          <span key={index}>{part}</span>
        ),
      )}
    </>
  );
}

function CategoryPill({
  on,
  onClick,
  children,
}: {
  on: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-pressed={on}
      onClick={onClick}
      className={cx(
        "inline-flex h-8 items-center rounded-full border px-3 text-[11px] font-semibold transition-colors",
        on
          ? "border-bgw-primary bg-bgw-primary text-bgw-on-primary"
          : "border-bgw-border bg-bgw-elevated text-bgw-muted hover:bg-bgw-subtle hover:text-bgw-ink",
      )}
    >
      {children}
    </button>
  );
}

function CodeCopy({ value }: { value: string }) {
  const [copied, copy] = useCopy();
  const done = copied === value;
  return (
    <button
      type="button"
      onClick={() => copy(value)}
      className="inline-flex h-7 shrink-0 items-center rounded-lg bg-bgw-primary px-2.5 text-[11px] font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover"
    >
      {done ? "Copied" : "Copy"}
      <span role="status" aria-live="polite" className="sr-only">
        {done ? "Copied to clipboard" : ""}
      </span>
    </button>
  );
}

function ToolCard({
  recipe,
  active,
  onSelect,
}: {
  recipe: Recipe;
  active: boolean;
  onSelect: (next: Recipe) => void;
}) {
  return (
    <button
      type="button"
      aria-pressed={active}
      onClick={() => onSelect(recipe)}
      className={cx(
        "flex min-w-0 flex-col gap-2 rounded-xl p-2.5 text-left transition-colors",
        active
          ? "border-2 border-bgw-primary bg-bgw-primary-soft/60"
          : "border border-bgw-border bg-bgw-elevated hover:border-bgw-strong hover:bg-bgw-surface",
      )}
    >
      <div className="flex items-start justify-between gap-1.5">
        <ToolLogo id={recipe.id} />
        {recipe.tested ? (
          <span
            title="Verified: this snippet is asserted in ui/tests/recipes.test.ts"
            className="mt-0.5 flex size-4 items-center justify-center rounded-full bg-bgw-sage-soft text-bgw-sage"
          >
            <Check size={9} weight="bold" aria-hidden />
            <span className="sr-only">Verified</span>
          </span>
        ) : null}
      </div>
      <div className="min-w-0">
        <div
          className={cx(
            "truncate text-[13px] font-bold",
            active ? "text-bgw-primary" : "text-bgw-ink",
          )}
        >
          {recipe.name}
        </div>
        <div className="truncate text-[10px] text-bgw-muted" title={recipe.summary}>
          {recipe.summary}
        </div>
      </div>
    </button>
  );
}

export default function QuickStart() {
  const isAdmin = useIsAdmin();
  const client = useQueryClient();
  const models = useModels();
  const [params, setParams] = useSearchParams();
  const [initialOs] = useState(defaultOs);
  const [category, setCategory] = useState<Category | "all">("all");
  const [apiKey, setApiKey] = useState("");
  const [minted, setMinted] = useState<string | null>(null);
  const [creatingKey, setCreatingKey] = useState(false);
  const origin = window.location.origin;
  const wireHintId = useId();
  const fileHintId = useId();
  const openai = `${origin}/v1`;
  const key = apiKey.trim() || "sk-rr-...";

  const requestedTool = params.get("tool") ?? params.get("client");
  const guide = RECIPES.find((recipe) => recipe.id === requestedTool) ?? RECIPES[0]!;
  const requestedProtocol = params.get("api") as Protocol | null;
  const protocol = guide.protocols.includes(requestedProtocol as Protocol)
    ? (requestedProtocol as Protocol)
    : guide.protocols[0]!;
  const requestedOs = params.get("os") as OS | null;
  const os = requestedOs && OSES.includes(requestedOs) ? requestedOs : initialOs;

  const availableModels = (models.data ?? []).filter((model) => model.enabled && model.available);
  const preferred =
    protocol === "anthropic"
      ? (ref: string) => ref.toLowerCase().includes("claude")
      : (ref: string) => /^openai\//i.test(ref) && /gpt|codex/i.test(ref);
  const requestedModel = params.get("model");
  const example =
    availableModels.find((model) => model.ref === requestedModel) ??
    availableModels.find((model) => preferred(model.ref)) ??
    availableModels[0];
  const modelRef = example?.ref ?? "provider/model";
  const modelGroups = Array.from(new Set(availableModels.map((model) => model.provider))).map(
    (provider) => ({
      provider,
      models: availableModels.filter((model) => model.provider === provider),
    }),
  );
  const content = guide.build({ origin, openai, key, model: modelRef });
  const preview = apiKey.trim()
    ? guide.build({ origin, openai, key: "••••••••", model: modelRef })
    : content;
  const code = content.code[protocol] ?? "";
  const env = content.env?.[os];
  const path = content.file?.[os];
  const showOs = content.file ? new Set(Object.values(content.file)).size > 1 : false;
  const baseUrl = protocol === "openai" ? openai : origin;
  const baseLabel = protocol === "openai" ? "OpenAI base URL" : "Anthropic base URL";

  const visible = useMemo(
    () => RECIPES.filter((recipe) => category === "all" || recipe.category === category),
    [category],
  );

  const update = (patch: Record<string, string | null>) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        for (const [name, value] of Object.entries(patch)) {
          if (value === null) next.delete(name);
          else next.set(name, value);
        }
        return next;
      },
      { replace: true },
    );

  const selectTool = (next: Recipe) => {
    const api = next.protocols.includes(protocol) ? protocol : next.protocols[0]!;
    update({ tool: next.id, api });
  };

  return (
    <>
      <PageHeader
        title="Quick start"
        subtitle="Pick a client, copy its base URL and a key, and it is talking to the gateway in two minutes."
      />

      <div className="grid grid-cols-1 items-start gap-5 xl:grid-cols-12">
        <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-4 xl:col-span-5">
          <div className="flex items-center justify-between gap-2">
            <h2 className="text-sm font-bold text-bgw-ink">Choose your tool</h2>
            <span className="font-mono text-[11px] tabular-nums text-bgw-muted">
              {RECIPES.length} tools
            </span>
          </div>

          <div className="mt-3">
            <Select
              value={guide.id}
              ariaLabel="Choose client"
              onChange={(id) => {
                const choice = RECIPES.find((row) => row.id === id);
                if (choice) selectTool(choice);
              }}
            >
              {RECIPES.map((recipe) => (
                <option value={recipe.id} key={recipe.id}>
                  {recipe.name}
                </option>
              ))}
            </Select>
          </div>

          <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
            <CategoryPill on={category === "all"} onClick={() => setCategory("all")}>
              All
            </CategoryPill>
            {CATEGORIES.map((entry) => (
              <CategoryPill
                key={entry.id}
                on={category === entry.id}
                onClick={() => setCategory(entry.id)}
              >
                {entry.label}
              </CategoryPill>
            ))}
          </div>

          <div className="mt-3 grid grid-cols-2 gap-2.5">
            {visible.map((recipe) => (
              <ToolCard
                key={recipe.id}
                recipe={recipe}
                active={recipe.id === guide.id}
                onSelect={selectTool}
              />
            ))}
          </div>
        </section>

        <section className="min-w-0 overflow-hidden rounded-2xl border border-bgw-border bg-bgw-surface xl:col-span-7 xl:sticky xl:top-4">
          <div className="flex flex-wrap items-start justify-between gap-3 px-5 pt-4">
            <div className="flex min-w-0 items-start gap-3">
              <ToolLogo id={guide.id} size="lg" />
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-lg font-bold tracking-tight text-bgw-ink">
                    Setup {guide.name}
                  </h2>
                  <Badge>{CATEGORY_LABELS[guide.category]}</Badge>
                  <Badge
                    tone={guide.tested ? "pos" : "warn"}
                    title={
                      guide.tested
                        ? "This configuration text is asserted by ui/tests/recipes.test.ts"
                        : "Not covered by a test yet; check it against the tool's documentation"
                    }
                  >
                    {guide.tested ? "Verified" : "unverified"}
                  </Badge>
                </div>
                <p id={wireHintId} className="mt-1 text-xs leading-relaxed text-bgw-muted">
                  {guide.description}
                </p>
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {guide.protocols.length > 1 ? (
                <Segmented
                  ariaLabel="Wire format"
                  aria-describedby={wireHintId}
                  value={protocol}
                  onChange={(next) => update({ api: next })}
                  options={guide.protocols.map((id) => ({ id, label: PROTOCOL_LABELS[id] }))}
                />
              ) : (
                <Badge tone="info">{PROTOCOL_LABELS[guide.protocols[0]!]}</Badge>
              )}
              {showOs ? (
                <Segmented
                  ariaLabel="Operating system"
                  aria-describedby={fileHintId}
                  value={os}
                  onChange={(next) => update({ os: next })}
                  options={OSES.map((id) => ({ id, label: OS_LABELS[id] }))}
                />
              ) : null}
            </div>
          </div>

          <div className="mt-4 grid grid-cols-1 items-end gap-3 border-y border-bgw-border bg-bgw-elevated px-5 py-4 sm:grid-cols-2">
            <div className="min-w-0">
              <span className="mb-1.5 block font-mono text-[10px] uppercase tracking-wider text-bgw-muted">
                {baseLabel}
              </span>
              <div className="flex h-10 min-w-0 items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-surface pl-3 pr-1.5">
                <span className="min-w-0 truncate font-mono text-xs text-bgw-ink" title={baseUrl}>
                  {baseUrl}
                </span>
                <CopyButton value={baseUrl} label="Copy" className="h-7 shrink-0 px-2 text-[11px]" />
              </div>
            </div>

            <div className="min-w-0">
              <span className="mb-1.5 block font-mono text-[10px] uppercase tracking-wider text-bgw-muted">
                Model
              </span>
              {models.isError ? (
                <div className="flex h-10 min-w-0 items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-surface px-3">
                  <span className="truncate text-xs text-bgw-muted">Models unavailable</span>
                  <Button
                    variant="quiet"
                    size="sm"
                    onClick={() => void models.refetch()}
                    className="h-7 shrink-0 px-2 text-[11px]"
                  >
                    Retry
                  </Button>
                </div>
              ) : models.isLoading ? (
                <div className="flex h-10 items-center rounded-xl border border-bgw-border bg-bgw-surface px-3 text-xs text-bgw-muted">
                  Loading models…
                </div>
              ) : availableModels.length ? (
                <Select
                  value={modelRef}
                  onChange={(ref) => update({ model: ref })}
                  ariaLabel="Choose model"
                  className="h-10 rounded-xl border-bgw-border bg-bgw-surface"
                >
                  {modelGroups.map((group) => (
                    <optgroup key={group.provider} label={group.provider}>
                      {group.models.map((model) => (
                        <option value={model.ref} key={model.ref}>
                          {model.ref}
                        </option>
                      ))}
                    </optgroup>
                  ))}
                </Select>
              ) : (
                <div className="flex h-10 min-w-0 items-center justify-between gap-2 rounded-xl border border-bgw-border bg-bgw-surface px-3">
                  <span className="truncate text-xs text-bgw-muted">No enabled model</span>
                  {isAdmin ? (
                    <Link to="/models" className="shrink-0 text-[11px] font-semibold text-bgw-primary underline">
                      Enable one
                    </Link>
                  ) : (
                    <span className="shrink-0 text-[11px] text-bgw-muted">ask an admin</span>
                  )}
                </div>
              )}
            </div>

            <div className="min-w-0 sm:col-span-2">
              <label
                htmlFor="quickstart-key"
                className="mb-1.5 block font-mono text-[10px] uppercase tracking-wider text-bgw-muted"
              >
                Gateway API key
              </label>
              <div className="flex h-10 min-w-0 items-center gap-1.5 rounded-xl border border-bgw-border bg-bgw-surface pl-3 pr-1.5">
                <input
                  id="quickstart-key"
                  value={apiKey}
                  type="password"
                  autoComplete="off"
                  aria-label="Gateway API key"
                  placeholder="sk-rr-…"
                  onChange={(event) => {
                    setApiKey(event.target.value);
                    setMinted(null);
                  }}
                  className="h-full min-w-0 flex-1 bg-transparent font-mono text-xs text-bgw-ink placeholder:text-bgw-strong focus:outline-none"
                />
                {minted === apiKey && minted ? (
                  <span className="shrink-0 text-[10px] font-semibold text-bgw-amber">shown once</span>
                ) : null}
                {apiKey.trim() ? (
                  <CopyButton value={apiKey.trim()} label="Copy key" className="h-7 shrink-0 px-2 text-[11px]" />
                ) : null}
                {isAdmin ? (
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => setCreatingKey(true)}
                    className="h-7 shrink-0 px-2 text-[11px]"
                  >
                    + Mint key
                  </Button>
                ) : null}
              </div>
            </div>
          </div>

          <div className="space-y-3.5 px-5 py-4">
            <div className="overflow-hidden rounded-xl border border-bgw-strong">
              <div className="flex flex-wrap items-center justify-between gap-2 bg-[#1C1917] px-3 py-2">
                <div className="flex min-w-0 items-center gap-2">
                  {content.file ? (
                    <>
                      <code
                        className="min-w-0 truncate rounded bg-white/10 px-1.5 py-0.5 font-mono text-[10px] text-[#E7E5E4]"
                        title={path}
                      >
                        {path}
                      </code>
                      <span className="shrink-0 font-mono text-[10px] uppercase tracking-wide text-[#A8A29E]">
                        {content.lang}
                      </span>
                    </>
                  ) : (
                    <span className="font-mono text-[10px] font-semibold uppercase tracking-wide text-[#A8A29E]">
                      {content.lang}
                    </span>
                  )}
                </div>
                <CodeCopy value={code} />
              </div>
              <pre className="overflow-x-auto bg-[#141210] px-3 py-3 font-mono text-[12px] leading-relaxed text-[#E7E5E4]">
                <code>{preview.code[protocol] ?? ""}</code>
              </pre>
            </div>

            <p id={fileHintId} className="sr-only">
              {showOs
                ? `The ${OS_LABELS[os]} configuration path is ${path ?? "not a file"}.`
                : "The gateway is available on every operating system."}
            </p>

            {env ? (
              <div className="flex min-w-0 items-center gap-2 rounded-xl border border-bgw-border bg-bgw-elevated px-3 py-2">
                <span className="shrink-0 font-mono text-[10px] font-semibold uppercase tracking-wide text-bgw-muted">
                  {os === "windows" ? "powershell" : "shell"}
                </span>
                <code className="min-w-0 flex-1 truncate font-mono text-[11px] text-bgw-ink" title={env}>
                  {preview.env?.[os] ?? ""}
                </code>
                <CopyButton value={env} label="Copy" className="h-6 shrink-0 px-2 text-[11px]" />
              </div>
            ) : null}

            <ol className="space-y-1.5">
              {content.steps.map((step, index) => (
                <li key={step} className="flex gap-2.5 text-xs leading-relaxed text-bgw-muted">
                  <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-bgw-primary-soft text-[10px] font-bold text-bgw-primary tnum">
                    {index + 1}
                  </span>
                  <span className="min-w-0">
                    <InlineCode text={step} />
                  </span>
                </li>
              ))}
            </ol>

            {content.note ? (
              <p className="rounded-xl border border-bgw-border bg-bgw-primary-soft/40 px-3 py-2 text-[11px] leading-relaxed text-bgw-muted">
                <InlineCode text={content.note} />
              </p>
            ) : null}

            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-bgw-border pt-3">
              <span className="text-[11px] text-bgw-muted">
                {apiKey.trim() ? "Snippets include your key." : "Snippets update as you type a key."}
              </span>
              <Link
                to={`/playground/chat?model=${encodeURIComponent(modelRef)}`}
                className="inline-flex h-8 items-center gap-1.5 rounded-[var(--radius-control)] bg-bgw-primary px-3 text-xs font-semibold text-bgw-on-primary transition-colors hover:bg-bgw-primary-hover"
              >
                Test in Playground →
              </Link>
            </div>
          </div>
        </section>
      </div>

      <details className="mt-4 rounded-2xl border border-bgw-border bg-bgw-surface px-5 py-4">
        <summary className="cursor-pointer text-sm font-bold text-bgw-ink">
          Gateway URLs and supported endpoints
        </summary>
        <div className="mt-4 grid gap-4 lg:grid-cols-2">
          <ConnectionCard showQuickStartLink={false} />
          <dl className="divide-y divide-bgw-border text-xs">
            {ENDPOINTS.map(([endpoint, name]) => (
              <div key={endpoint} className="flex flex-wrap items-center justify-between gap-2 py-2">
                <dt className="font-mono text-bgw-ink">{endpoint}</dt>
                <dd className="text-[11px] text-bgw-muted">{name}</dd>
              </div>
            ))}
          </dl>
        </div>
      </details>

      {creatingKey ? (
        <CreateKeyModal
          onClose={() => setCreatingKey(false)}
          onCreated={(created) => {
            setApiKey(created.key);
            setMinted(created.key);
            setCreatingKey(false);
            void client.invalidateQueries({ queryKey: qk.keys });
            void client.invalidateQueries({ queryKey: qk.system });
          }}
        />
      ) : null}
    </>
  );
}
