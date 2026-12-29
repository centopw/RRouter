import { useId, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Tile } from "../../components/molecules/Tile";
import { Button, ErrorNote, Field, Input } from "../../components/ui";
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
  const formId = useId();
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
      toast.success(next ? "Default saved" : "Default cleared");
      void client.invalidateQueries({ queryKey: qk.capabilities });
      void client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (cause) {
      setError(cause);
    } finally {
      setSaving(false);
    }
  }

  return (
    <Tile
      title="Default"
      span="col-span-12 min-[1180px]:col-span-4"
      aside={
        <Button form={formId} type="submit" size="sm" variant="secondary" loading={saving} disabled={next === stored}>
          {next || !stored ? "Save default" : "Clear default"}
        </Button>
      }
    >
      <form id={formId} className="flex flex-1 flex-col gap-3" onSubmit={(event) => { event.preventDefault(); void save(); }}>
        <Field label={capability === "search" ? "Provider or model" : "Model"}>
          <Input size="lg" mono list={listId} value={value} disabled={saving}
            onChange={(next) => { setDraft(next.slice(0, 200)); setError(null); }}
            placeholder={capability === "search" ? "provider or provider/model" : "provider/model"}
            autoComplete="off" />
        </Field>
        <datalist id={listId}>{suggestions.map((ref) => <option key={ref} value={ref} />)}</datalist>
        {error ? <ErrorNote title="Could not save the default" error={error} /> : null}
      </form>
    </Tile>
  );
}
