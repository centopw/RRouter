import { useId, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Button, Card, ErrorNote, Field, control } from "../../components/ui";
import { useToast } from "../../components/toast";
import { api } from "../../lib/api";
import { qk, type Capabilities, type CapabilityName } from "../../lib/queries";
import { GATEWAY_SETTINGS_KEY } from "../settings/gateway-settings";

export function DefaultEditor({ capability, stored, suggestions }: {
  capability: CapabilityName;
  stored: string | null;
  suggestions: string[];
}) {
  const listId = useId();
  const client = useQueryClient();
  const toast = useToast();
  const [draft, setDraft] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const value = draft ?? stored ?? "";
  const next = value.trim() || null;

  async function save() {
    if (saving || next === stored) return;
    setSaving(true);
    setError(null);
    try {
      await api.put("/api/settings", { capability_defaults: { [capability]: next } });
      client.setQueryData<Capabilities>(qk.capabilities, (old) =>
        old ? { ...old, defaults: { ...old.defaults, [capability]: next } } : old,
      );
      setDraft(null);
      toast.success(next ? "Default route saved" : "Default route cleared");
      void client.invalidateQueries({ queryKey: qk.capabilities });
      void client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (cause) {
      setError(cause);
    } finally {
      setSaving(false);
    }
  }

  return (
    <Card className="p-4 sm:p-5">
      <form onSubmit={(event) => { event.preventDefault(); void save(); }}>
        <div className="grid gap-x-8 gap-y-3 md:grid-cols-[minmax(12rem,1fr)_minmax(14rem,2fr)]">
          <div>
            <h2 className="text-lead font-semibold">Default route</h2>
            <p className="mt-1 max-w-[42ch] text-small text-muted">
              Used when a client omits its model. Leave blank to require a model with every request.
            </p>
          </div>
          <div className="flex flex-wrap items-end gap-2">
            <Field label={capability === "search" ? "Provider or model" : "Model reference"} className="min-w-0 flex-[1_1_14rem]">
              <input list={listId} value={value} maxLength={200} disabled={saving}
                onChange={(event) => { setDraft(event.target.value); setError(null); }}
                placeholder={capability === "search" ? "Provider or provider/model" : "provider/model"}
                autoComplete="off" spellCheck={false} className={control + " font-mono"} />
            </Field>
            <datalist id={listId}>{suggestions.map((ref) => <option key={ref} value={ref} />)}</datalist>
            <Button type="submit" variant="primary" loading={saving} disabled={next === stored}>
              {next || !stored ? "Save default" : "Clear default"}
            </Button>
          </div>
        </div>
        {error ? <ErrorNote className="mt-3" title="Could not save default route" error={error} /> : null}
      </form>
    </Card>
  );
}
