import { useId, useState } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  CopyButton,
  Dot,
  Field,
  Input,
  ErrorNote,
  PageHeader,
  SectionLabel,
  Segmented,
  Select,
} from "../components/ui";
import { ConnectionCard } from "../components/connection-card";
import { CreateKeyModal } from "../components/create-key-modal";
import { qk, useIsAdmin, useModels } from "../lib/queries";

import {
  defaultOs,
  OSES,
  OS_LABELS,
  PROTOCOL_LABELS,
  RECIPES,
  type OS,
  type Protocol,
  type Recipe,
} from "./quickstart/recipes";

function InlineCode({ text }: { text: string }) {
  return (
    <>
      {text.split(/(`[^`]+`)/g).map((part, index) =>
        part.startsWith("`") && part.endsWith("`") ? (
          <code
            key={index}
            className="rounded bg-surface-3 px-1 py-0.5 font-mono text-[0.95em] text-fg"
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

function Sample({ code, preview, label }: { code: string; preview: string; label: string }) {
  return (
    <div className="rounded-lg border border-line bg-[var(--color-surface-2)]">
      <pre className="overflow-x-auto px-3 py-2.5 text-caption leading-relaxed text-muted">
        <code>{preview}</code>
      </pre>
      <div className="flex items-center justify-between border-t border-line px-3 py-1.5">
        <span className="text-caption text-faint">{label}</span>
        <CopyButton value={code} label="Copy configuration" className="h-7 px-2 text-caption" />
      </div>
    </div>
  );
}

export default function QuickStart() {
  const isAdmin = useIsAdmin();
  const client = useQueryClient();
  const models = useModels();
  const [params, setParams] = useSearchParams();
  const [initialOs] = useState(defaultOs);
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
      <PageHeader title="Quick start" subtitle="Connect your app to this gateway." />
      <div className="mb-4 grid grid-cols-1 gap-4 xl:grid-cols-12">
      <Card className="grid gap-5 p-5 md:grid-cols-2 xl:col-span-7">
        <Field label="Client" hint="The guide below updates when you choose a client.">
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
        </Field>
        {models.isError ? (
          <ErrorNote error={models.error} onRetry={() => void models.refetch()} />
        ) : models.isLoading ? (
          <p role="status" className="text-small text-muted">
            Loading models…
          </p>
        ) : availableModels.length ? (
          <Field label="Model">
            <Select
              value={modelRef}
              onChange={(ref) => update({ model: ref })}
              ariaLabel="Choose model"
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
          </Field>
        ) : (
          <div>
            <h2 className="text-body font-medium">No enabled model available</h2>
            {isAdmin ? (
              <Link to="/models" className="text-small text-accent-text underline">
                Open Models to enable one
              </Link>
            ) : (
              <p className="text-small text-muted">
                Ask your administrator for a model your key can call.
              </p>
            )}
          </div>
        )}
        <div className="border-t border-line pt-4 md:col-span-2">
          <Field
            label="Gateway API key"
            hint={
              minted === apiKey && minted
                ? "Copy the key now. You can retrieve it only during this visit."
                : isAdmin
                  ? "Paste an existing key or create one. Copied examples include the key."
                  : "Use the client key supplied by your administrator."
            }
          >
            <div className="flex flex-wrap items-center gap-2">
              <Input
                value={apiKey}
                type="password"
                autoComplete="off"
                ariaLabel="Gateway API key"
                placeholder="sk-rr-…"
                className="flex-1 font-mono"
                onChange={(value) => {
                  setApiKey(value);
                  setMinted(null);
                }}
              />
              {apiKey.trim() && <CopyButton value={apiKey.trim()} label="Copy key" />}
              {isAdmin && <Button onClick={() => setCreatingKey(true)}>Create key</Button>}
            </div>
          </Field>
        </div>
      </Card>

      <Card className="flex flex-col justify-between gap-3 p-5 xl:col-span-5">
        <div className="flex items-center justify-between gap-2">
          <SectionLabel>Gateway</SectionLabel>
          <Badge tone="pos">
            <Dot tone="pos" />
            online
          </Badge>
        </div>
        <div className="flex flex-col gap-2">
          <div className="flex items-center justify-between gap-2 rounded-[var(--radius-surface)] border border-line bg-surface-2 px-3 py-2">
            <span className="min-w-0 truncate font-mono text-small text-fg">{openai}</span>
            <CopyButton value={openai} label="Copy" className="h-7 shrink-0 px-2 text-caption" />
          </div>
          <div className="flex items-center justify-between gap-2 rounded-[var(--radius-surface)] border border-line bg-surface-2 px-3 py-2">
            <span className="min-w-0 truncate font-mono text-small text-fg">{origin}</span>
            <CopyButton value={origin} label="Copy" className="h-7 shrink-0 px-2 text-caption" />
          </div>
        </div>
        <dl className="grid grid-cols-2 gap-x-3 gap-y-2 border-t border-line pt-3 text-caption">
          <div>
            <dt className="text-faint">wire format</dt>
            <dd className="font-medium text-fg">{PROTOCOL_LABELS[protocol]}</dd>
          </div>
          <div>
            <dt className="text-faint">models</dt>
            <dd className="font-mono tabular-nums text-fg">
              {availableModels.length.toLocaleString()} available
            </dd>
          </div>
          <div>
            <dt className="text-faint">api key</dt>
            <dd className="text-fg">
              {minted ? "minted just now" : apiKey.trim() ? "custom" : "not set"}
            </dd>
          </div>
          <div>
            <dt className="text-faint">client</dt>
            <dd className="truncate text-fg">{guide.name}</dd>
          </div>
        </dl>
      </Card>
      </div>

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

      <Card className="min-w-0 overflow-hidden">
        <div className="border-b border-line px-5 py-4">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-lead font-semibold text-fg">{guide.name} configuration</h2>
                <Badge
                  tone={guide.tested ? "pos" : "neutral"}
                  title={
                    guide.tested
                      ? "This configuration text is asserted by ui/tests/recipes.test.ts"
                      : "Not covered by a test yet; check it against the tool's documentation"
                  }
                >
                  {guide.tested ? "tested" : "untested"}
                </Badge>
              </div>
              <p id={wireHintId} className="mt-0.5 text-small text-muted">
                {guide.summary}
              </p>
            </div>
            {guide.protocols.length > 1 ? (
              <Segmented
                ariaLabel="Wire format"
                aria-describedby={wireHintId}
                value={protocol}
                onChange={(next) => update({ api: next })}
                options={guide.protocols.map((id) => ({ id, label: PROTOCOL_LABELS[id] }))}
              />
            ) : (
              <Badge>{PROTOCOL_LABELS[guide.protocols[0]!]}</Badge>
            )}
          </div>
        </div>

        <div className="space-y-5 px-5 py-4">
          {content.file ? (
            <div>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span
                  id={fileHintId}
                  className="text-caption font-medium tracking-wide text-faint uppercase"
                >
                  File to edit
                </span>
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
              <div className="mt-2 flex items-center gap-2 rounded-lg border border-line bg-[var(--color-surface-2)] px-3 py-2">
                <code className="min-w-0 flex-1 break-all font-mono text-small text-fg">{path}</code>
                <CopyButton value={path ?? ""} label="Copy path" className="h-7 px-2 text-caption" />
              </div>
            </div>
          ) : (
            <div className="rounded-lg border border-line bg-[var(--color-surface-2)] px-3 py-2.5">
              <div className="text-caption font-medium tracking-wide text-faint uppercase">
                Where to configure
              </div>
              <p className="mt-1 text-small text-muted">
                No file: this tool stores the endpoint in its own settings.
              </p>
            </div>
          )}

          <ol className="space-y-2">
            {content.steps.map((step, index) => (
              <li key={step} className="flex gap-2 text-small leading-relaxed text-muted">
                <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-surface-3 text-caption font-semibold text-fg tnum">
                  {index + 1}
                </span>
                <span>
                  <InlineCode text={step} />
                </span>
              </li>
            ))}
          </ol>

          <div>
            <div className="mb-2 flex items-center gap-2">
              <span className="text-caption font-medium tracking-wide text-faint uppercase">
                {content.file ? "Configuration" : "Values to paste"}
              </span>
              {content.env ? (
                <span className="text-caption text-faint">· set the key separately</span>
              ) : null}
            </div>
            <Sample code={code} preview={preview.code[protocol] ?? ""} label={content.lang} />
          </div>

          {env ? (
            <div>
              <div className="mb-2 text-caption font-medium tracking-wide text-faint uppercase">
                Set the key
              </div>
              <Sample
                code={env}
                preview={preview.env?.[os] ?? ""}
                label={os === "windows" ? "powershell" : "shell"}
              />
            </div>
          ) : null}

          {content.note ? (
            <p className="text-caption leading-relaxed text-faint">
              <InlineCode text={content.note} />
            </p>
          ) : null}
        </div>
      </Card>
      <details className="mt-4 rounded-[var(--radius-card)] border border-line bg-surface px-5 py-4">
        <summary className="cursor-pointer font-medium">Gateway URLs and supported endpoints</summary>
        <div className="mt-4">
          <ConnectionCard showQuickStartLink={false} />
        </div>
        <dl className="divide-y divide-line text-small">
          {[
            ["/v1/chat/completions", "OpenAI Chat Completions"],
            ["/v1/responses", "OpenAI Responses"],
            ["/v1/messages", "Anthropic Messages"],
            ["/v1/responses/compact", "OpenAI server compaction"],
            ["/v1/models", "Models available to this key"],
          ].map(([path, name]) => (
            <div key={path} className="flex flex-wrap justify-between gap-2 py-2">
              <dt className="font-mono">{path}</dt>
              <dd className="text-muted">{name}</dd>
            </div>
          ))}
        </dl>
      </details>
    </>
  );
}
