import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Disclosure,
  ErrorNote,
  Field,
  Input,
  Select,
} from "../../components/ui";
import {
  api,
  type Connection,
  type ModelProvider,
} from "../../lib/api";
import { qk } from "../../lib/queries";

export function ApiKeyStep({
  providers,
  pending,
  error,
  onRetryProviders,
  onConnected,
}: {
  providers: ModelProvider[];
  pending: boolean;
  error: unknown;
  onRetryProviders: () => void;
  onConnected: (connection: Connection) => void;
}) {
  const client = useQueryClient();
  const [provider, setProvider] = useState("");
  const [key, setKey] = useState("");
  const [label, setLabel] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [reveal, setReveal] = useState(false);

  const selected = provider || providers[0]?.id || "";

  const save = useMutation({
    mutationFn: () =>
      api.post<Connection>("/api/connections", {
        provider: selected,
        auth_type: "api_key",
        name: label.trim() || null,
        credentials: {
          api_key: key.trim(),
          ...(baseUrl.trim() ? { base_url_override: baseUrl.trim() } : {}),
        },
      }),
    onSuccess: (connection) => {
      void client.invalidateQueries({ queryKey: qk.connections });
      void client.invalidateQueries({ queryKey: qk.modelProviders });
      void client.invalidateQueries({ queryKey: qk.models });
      void client.invalidateQueries({ queryKey: qk.system });
      setKey("");
      onConnected(connection);
    },
  });

  return (
    <form
      className="mt-7 flex max-w-[560px] flex-col gap-5"
      onSubmit={(e) => {
        e.preventDefault();
        if (selected && key.trim() && !save.isPending) save.mutate();
      }}
    >
      <Field label="Provider" hint="Choose the provider that issued your key.">
        {pending ? (
          <div className="h-8 w-full animate-pulse rounded-lg bg-surface-2" />
        ) : (
          <Select value={selected} onChange={setProvider} ariaLabel="api key provider">
            {providers.map((p) => (
              <option key={p.id} value={p.id}>
                {p.display}
              </option>
            ))}
          </Select>
        )}
      </Field>

      {error ? <ErrorNote error={error} onRetry={onRetryProviders} /> : null}

      <Field label="API key" hint="Find it in your provider's dashboard under API keys.">
        <div className="flex items-center gap-2">
          <Input
            value={key}
            onChange={setKey}
            type={reveal ? "text" : "password"}
            placeholder="Paste your key"
            ariaLabel="api key"
          />
          <Button onClick={() => setReveal((v) => !v)} className="w-16 justify-center">
            {reveal ? "Hide" : "Show"}
          </Button>
        </div>
      </Field>

      <Field label="Label (optional)" hint="A name so you can tell accounts apart later.">
        <Input value={label} onChange={setLabel} placeholder="e.g. Personal OpenAI" ariaLabel="account label" />
      </Field>

      <Disclosure title="Advanced" contentClassName="px-4 py-4">
        <Field label="Base URL" hint="For a different deployment, enter its full inference endpoint. Leave blank to use the provider default.">
          <Input
            value={baseUrl}
            onChange={setBaseUrl}
            placeholder="https://example.com/v1/chat/completions"
            ariaLabel="base url override"
          />
        </Field>
      </Disclosure>

      <div className="flex items-start gap-3 rounded-[var(--radius-card)] border border-line bg-surface px-4 py-3 text-body text-muted">
        <svg
          aria-hidden
          width="18"
          height="18"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.8"
          strokeLinecap="round"
          className="mt-0.5 shrink-0"
        >
          <path d="M12 21a9 9 0 100-18 9 9 0 000 18zM12 11v5M12 8h.01" />
        </svg>
        <span>The key is stored on this machine and is never shown again after you save.</span>
      </div>

      {save.isError ? <ErrorNote error={save.error} /> : null}

      <div className="flex items-center justify-end gap-2">
        <Button type="submit" variant="primary" disabled={!selected || !key.trim() || save.isPending}>
          {save.isPending ? "Saving…" : "Save provider account"}
        </Button>
      </div>
    </form>
  );
}
