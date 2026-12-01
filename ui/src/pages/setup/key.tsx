import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Button, CopyChip, ErrorNote, Field, Input } from "../../components/ui";
import { api, type NewKey } from "../../lib/api";
import { qk } from "../../lib/queries";

export function KeyStep({
  onBack,
  onCreated,
}: {
  onBack: () => void;
  onCreated: (created: NewKey) => void;
}) {
  const client = useQueryClient();
  const [name, setName] = useState("");
  const create = useMutation({
    mutationFn: () => api.post<NewKey>("/api/keys", { name: name.trim() || null }),
    onSuccess: (created) => {
      void client.invalidateQueries({ queryKey: qk.keys });
      void client.invalidateQueries({ queryKey: qk.system });
      onCreated(created);
    },
  });

  return (
    <form
      className="max-w-[560px]"
      onSubmit={(e) => {
        e.preventDefault();
        if (!create.isPending) create.mutate();
      }}
    >
      <Field label="Key name" hint="A label so you can tell keys apart and revoke the right one later.">
        <Input value={name} onChange={setName} placeholder="e.g. laptop" ariaLabel="key name" />
      </Field>
      {create.isError ? (
        <div className="mt-4">
          <ErrorNote error={create.error} />
        </div>
      ) : null}
      <div className="mt-7 flex flex-wrap items-center gap-2 border-t border-line pt-6">
        <Button onClick={onBack}>Back</Button>
        <Button type="submit" variant="primary" disabled={create.isPending} className="ml-auto">
          {create.isPending ? "Creating…" : "Create client key"}
        </Button>
      </div>
    </form>
  );
}

export function KeyCreatedStep({
  created,
  baseUrl,
  onContinue,
}: {
  created: NewKey;
  baseUrl: string;
  onContinue: () => void;
}) {
  return (
    <div className="max-w-[640px]">
      <div className="rounded-[var(--radius-card)] border border-[var(--color-warn)]/35 bg-[var(--color-warn)]/10 px-5 py-4 text-body text-[var(--color-warn-ink)]">
        Save this key in your password manager.
      </div>

      <div className="mt-4">
        <div className="text-body text-muted">Your key</div>
        <div className="mt-1.5">
          <CopyChip value={created.key} label="API key" className="w-full" />
        </div>
      </div>

      <div className="mt-4">
        <div className="text-body text-muted">Base URL</div>
        <div className="mt-1.5">
          <CopyChip value={baseUrl} label="base URL" className="w-full" />
        </div>
      </div>

      <p className="mt-4 text-body text-faint">
        Point any OpenAI-compatible client at the base URL and use the key above.
      </p>

      <div className="mt-8 flex flex-wrap items-center gap-2 border-t border-line pt-6">
        <Button variant="primary" arrow onClick={onContinue} className="ml-auto">
          Continue to first request
        </Button>
      </div>
    </div>
  );
}
