import { useEffect, useState } from "react";
import { useQuery, useMutation } from "@tanstack/react-query";
import { Button, CopyButton, ErrorNote, Field, Segmented, Select } from "../../components/ui";
import { list, type NewKey, type UsageEvent } from "../../lib/api";
import { responseError } from "../../lib/http";
import { useModels } from "../../lib/queries";
import { requestModels, successfulClientRequest } from "./first-request";
import { SNIPPET_LANGS, snippetFor, type SnippetLang } from "./snippets";

export type Receipt = { requestedModel: string; model: string; status: number; latency: number };

export function RequestStep({
  clientKey,
  baseUrl,
  provider,
  onBack,
  onModels,
  onAccounts,
  onFirst,
}: {
  clientKey: NewKey;
  baseUrl: string;
  provider?: string;
  onBack: () => void;
  onModels: () => void;
  onAccounts: () => void;
  onFirst: (receipt: Receipt) => void;
}) {
  const models = useModels();
  const candidates = requestModels(models.data ?? [], provider);
  const [chosen, setChosen] = useState("");
  const [lang, setLang] = useState<SnippetLang>("curl");
  const model = candidates.find((row) => row.ref === chosen)?.ref ?? candidates[0]?.ref ?? "";
  const events = useQuery({
    queryKey: ["setup", "first-request", clientKey.id],
    queryFn: () => list<UsageEvent>(`/api/usage?key_id=${encodeURIComponent(clientKey.id)}&limit=20`),
    refetchInterval: 2_000,
  });
  const hit = successfulClientRequest(events.data ?? [], clientKey.id);
  useEffect(() => {
    if (hit)
      onFirst({
        requestedModel: hit.requested_model ?? hit.model,
        model: hit.model,
        latency: hit.latency_ms,
        status: hit.status,
      });
  }, [hit, onFirst]);

  const send = useMutation({
    mutationFn: async (requestedModel: string): Promise<Receipt> => {
      const started = performance.now();
      const response = await fetch("/v1/chat/completions", {
        method: "POST",
        headers: { authorization: "Bearer " + clientKey.key, "content-type": "application/json" },
        body: JSON.stringify({
          model: requestedModel,
          messages: [{ role: "user", content: "ping" }],
          max_tokens: 16,
        }),
      });
      if (!response.ok) throw await responseError(response);
      const reply = await response.json();
      return {
        model: reply.model ?? requestedModel,
        requestedModel,
        status: response.status,
        latency: Math.round(performance.now() - started),
      };
    },
    onSuccess: onFirst,
  });

  const latest = events.data?.[0];
  return (
    <div className="space-y-5">
      {models.isLoading ? (
        <p role="status">Loading callable models…</p>
      ) : models.isError ? (
        <ErrorNote error={models.error} onRetry={() => void models.refetch()} />
      ) : !model ? (
        <div className="space-y-3 rounded-lg border border-line bg-surface-2 p-4">
          <h2 className="font-semibold">No callable model {provider ? "for " + provider : "yet"}</h2>
          <p className="text-small text-muted">
            Connect a provider or enable a model to send this request.
          </p>
          <div className="flex flex-wrap gap-2">
            <Button onClick={onAccounts}>Choose a provider</Button>
            <Button onClick={onModels}>Open Models</Button>
            <Button variant="quiet" onClick={() => void models.refetch()}>
              Refresh
            </Button>
          </div>
        </div>
      ) : (
        <>
          <Field label="Model">
            <Select
              ariaLabel="Model for first request"
              disabled={send.isPending}
              value={model}
              onChange={(value) => {
                setChosen(value);
                send.reset();
              }}
            >
              {candidates.map((m) => (
                <option key={m.ref} value={m.ref}>
                  {m.ref}
                </option>
              ))}
            </Select>
          </Field>
          <Button variant="primary" disabled={send.isPending} onClick={() => send.mutate(model)}>
            {send.isPending ? "Sending…" : "Send test request"}
          </Button>
          {send.isError && <ErrorNote error={send.error} />}
          {send.isPending && (
            <p role="status" className="text-small text-muted">
              Waiting for the model to respond…
            </p>
          )}
          {!send.isError && latest && latest.status >= 400 && (
            <p role="alert" className="text-small text-neg">
              Last request returned {latest.status}. {latest.error}
            </p>
          )}
          <details className="rounded-lg border border-line p-4">
            <summary className="cursor-pointer font-medium">Run it in your own client</summary>
            <div className="my-3 flex flex-wrap items-center justify-between gap-2">
              <Segmented
                value={lang}
                onChange={setLang}
                options={SNIPPET_LANGS}
                ariaLabel="Example language"
              />
              <CopyButton
                value={snippetFor(lang, baseUrl, clientKey.key, model)}
                label="Copy example"
              />
            </div>
            <pre className="overflow-x-auto rounded-lg bg-surface-2 p-3 text-small">
              {snippetFor(lang, baseUrl, clientKey.key, model)}
            </pre>
            <p role="status" className="mt-2 text-caption text-muted">
              This page checks for a successful request using your new key.
            </p>
          </details>
        </>
      )}
      {events.isError && <ErrorNote error={events.error} onRetry={() => void events.refetch()} />}
      <Button variant="quiet" disabled={send.isPending} onClick={onBack}>
        Back to client key
      </Button>
    </div>
  );
}
