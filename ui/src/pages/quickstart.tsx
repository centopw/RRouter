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
import { Badge, Button, CopyButton, cx, Disclosure, PageHeader, Segmented, Select } from "../components/ui";
import { Tile, TileGrid } from "../components/molecules/Tile";
import { ConnectionCard } from "../components/connection-card";
import { CreateKeyModal } from "../components/create-key-modal";
import { qk, useIsAdmin, useModels } from "../lib/queries";
import {
  CATEGORIES,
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
  "qwen-code": { color: "#B23C0C", path: siAlibabacloud.path },
  cursor: { color: "#0F0F0F", path: siCursor.path },
  windsurf: { color: "#09B6A2", path: siWindsurf.path },
  cline: { color: "#4F46E5", letter: "C" },
  "roo-code": { color: "#A63A0B", letter: "R" },
  "kilo-code": { color: "#4F46E5", letter: "K" },
  aider: { color: "#166534", letter: "a" },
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
      className={cx("flex shrink-0 items-center justify-center rounded-xl bg-tile-plate", box)}
    >
      {brand.path ? (
        <svg viewBox="0 0 24 24" className={glyph} fill={brand.color}>
          <path d={brand.path} />
        </svg>
      ) : (
        <span
          className={cx("font-black leading-none tracking-tight", size === "lg" ? "text-lg" : "text-body")}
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
            className="rounded-md bg-surface-2 px-1.5 py-0.5 font-mono text-small text-fg"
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
        "inline-flex h-9 max-sm:h-11 max-sm:min-w-11 items-center rounded-xl px-3.5 text-small font-medium transition-colors",
        on
          ? "bg-surface-3 text-fg"
          : "text-muted hover:text-fg",
      )}
    >
      {children}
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
          ? "bg-tile-cyan text-tile-ink"
          : "bg-surface-2 hover:bg-surface-3",
      )}
    >
      <div className="flex items-start justify-between gap-1.5">
        <ToolLogo id={recipe.id} />
        {recipe.tested ? (
          <span
            title="Tested with RRouter"
            className="flex size-4 items-center justify-center rounded-full bg-bgw-sage-soft text-bgw-sage"
          >
            <Check size={9} weight="bold" aria-hidden />
            <span className="sr-only">Tested</span>
          </span>
        ) : null}
      </div>
      <div className="min-w-0">
        <div
          className={cx(
            "truncate text-small font-semibold",
          )}
        >
          {recipe.name}
        </div>
        <div className={cx("truncate text-small", !active && "text-muted")} title={recipe.summary}>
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
      <PageHeader title="Quick start" />

      <TileGrid>
        <Tile title="Choose your tool" aside={`${RECIPES.length} tools`} span="col-span-12 xl:col-span-5" className="self-start">
            <Select
              className="h-11"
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
        </Tile>

        <Tile span="col-span-12 xl:col-span-7" className="self-start xl:sticky xl:top-4">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex min-w-0 items-start gap-3">
              <ToolLogo id={guide.id} size="lg" />
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-heading font-semibold">
                    Set up {guide.name}
                  </h2>
                  {guide.tested ? null : <Badge tone="warn" title="Check it against the tool's documentation">Not tested</Badge>}
                </div>
                <p id={wireHintId} className="mt-0.5 text-small text-muted text-pretty">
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

          <div className="mt-5 grid grid-cols-1 items-end gap-4 sm:grid-cols-2">
            <div className="min-w-0">
              <span className="mb-1.5 block text-small font-medium">
                {baseLabel}
              </span>
              <div className="flex h-11 min-w-0 items-center justify-between gap-2 rounded-xl bg-surface-2 pl-3 pr-1.5">
                <span className="min-w-0 truncate font-mono text-small text-fg" title={baseUrl}>
                  {baseUrl}
                </span>
                <CopyButton value={baseUrl} label="Copy" className="h-8 max-sm:h-11 shrink-0 px-3" />
              </div>
            </div>

            <div className="min-w-0">
              <span className="mb-1.5 block text-small font-medium">
                Model
              </span>
              {models.isError ? (
                <div className="flex h-11 min-w-0 items-center justify-between gap-2 rounded-xl bg-surface-2 px-3">
                  <span className="truncate text-small text-muted">Models unavailable</span>
                  <Button
                    variant="quiet"
                    onClick={() => void models.refetch()}
                    className="h-8 max-sm:h-11 shrink-0 px-3"
                  >
                    Retry
                  </Button>
                </div>
              ) : models.isLoading ? (
                <div className="flex h-11 items-center rounded-xl bg-surface-2 px-3 text-small text-muted">
                  Loading models…
                </div>
              ) : availableModels.length ? (
                <Select
                  value={modelRef}
                  onChange={(ref) => update({ model: ref })}
                  ariaLabel="Choose model"
                  className="h-11"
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
                <div className="flex h-11 min-w-0 items-center justify-between gap-2 rounded-xl bg-surface-2 px-3">
                  <span className="truncate text-small text-muted">No enabled model</span>
                  {isAdmin ? (
                    <Link
                      to="/models"
                      className="inline-flex shrink-0 max-sm:min-h-11 items-center text-small font-semibold text-accent-text"
                    >
                      Enable one
                    </Link>
                  ) : (
                    <span className="shrink-0 text-small text-muted">Ask an admin</span>
                  )}
                </div>
              )}
            </div>

            <div className="min-w-0 sm:col-span-2">
              <label
                htmlFor="quickstart-key"
                className="mb-1.5 block text-small font-medium"
              >
                API key
              </label>
              <div className="flex h-11 min-w-0 items-center gap-1.5 rounded-xl bg-surface-2 pl-3 pr-1.5">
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
                  className="h-full min-w-0 flex-1 bg-transparent font-mono text-small text-fg placeholder:text-faint focus:outline-none"
                />
                {minted === apiKey && minted ? (
                  <span className="shrink-0 text-small font-medium text-warn-ink">Shown once</span>
                ) : null}
                {apiKey.trim() ? (
                  <CopyButton value={apiKey.trim()} label="Copy key" className="h-8 max-sm:h-11 shrink-0 px-3" />
                ) : null}
                {isAdmin ? (
                  <Button
                    variant="secondary"
                    onClick={() => setCreatingKey(true)}
                    className="h-8 max-sm:h-11 shrink-0 px-3"
                  >
                    Create key
                  </Button>
                ) : null}
              </div>
            </div>
          </div>

          <div className="mt-4 space-y-4">
            <div className="overflow-hidden rounded-xl bg-surface-2">
              <div className="flex flex-wrap items-center justify-between gap-2 px-4 pt-3">
                <div className="flex min-w-0 items-center gap-2">
                  {content.file ? (
                    <>
                      <code
                        className="min-w-0 truncate font-mono text-small text-muted"
                        title={path}
                      >
                        {path}
                      </code>
                    </>
                  ) : (
                    <span className="text-small text-muted">
                      {content.lang}
                    </span>
                  )}
                </div>
                <CopyButton value={code} label="Copy" className="h-8 max-sm:h-11 shrink-0 px-3" />
              </div>
              <pre className="overflow-x-auto px-4 pb-4 pt-2 font-mono text-small leading-relaxed text-fg">
                <code>{preview.code[protocol] ?? ""}</code>
              </pre>
            </div>

            <p id={fileHintId} className="sr-only">
              {showOs
                ? `The ${OS_LABELS[os]} configuration path is ${path ?? "not a file"}.`
                : "The gateway is available on every operating system."}
            </p>

            {env ? (
              <div className="flex min-w-0 items-center gap-2 rounded-xl bg-surface-2 py-1.5 pl-4 pr-1.5">
                <span className="shrink-0 text-small text-muted">
                  {os === "windows" ? "PowerShell" : "Shell"}
                </span>
                <code className="min-w-0 flex-1 truncate font-mono text-small text-fg" title={env}>
                  {preview.env?.[os] ?? ""}
                </code>
                <CopyButton value={env} label="Copy" className="h-8 max-sm:h-11 shrink-0 px-3" />
              </div>
            ) : null}

            <ol className="space-y-2.5">
              {content.steps.map((step, index) => (
                <li key={step} className="flex gap-3 text-body">
                  <span className="flex size-6 shrink-0 items-center justify-center rounded-lg bg-surface-3 text-small font-semibold tnum">
                    {index + 1}
                  </span>
                  <span className="min-w-0">
                    <InlineCode text={step} />
                  </span>
                </li>
              ))}
            </ol>

            {content.note ? (
              <p className="text-small text-muted text-pretty">
                <InlineCode text={content.note} />
              </p>
            ) : null}

            <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
              <span className="text-small text-muted">
                {apiKey.trim() ? "The copied text includes your key." : "Enter a key to include it in the copied text."}
              </span>
              <Link
                to={`/playground/chat?model=${encodeURIComponent(modelRef)}`}
                className="inline-flex h-11 items-center rounded-xl bg-accent px-4 text-body font-semibold text-accent-ink transition-opacity hover:opacity-90"
              >
                Try it in the playground
              </Link>
            </div>
          </div>
        </Tile>
      </TileGrid>

      <Disclosure title="Addresses and endpoints" className="mt-2.5">
        <div className="grid gap-6 lg:grid-cols-2">
          <ConnectionCard showQuickStartLink={false} />
          <dl className="grid content-start gap-2.5 text-body">
            {ENDPOINTS.map(([endpoint, name]) => (
              <div key={endpoint} className="flex flex-wrap items-center justify-between gap-2">
                <dt className="font-mono text-small">{endpoint}</dt>
                <dd className="text-small text-muted">{name}</dd>
              </div>
            ))}
          </dl>
        </div>
      </Disclosure>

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
