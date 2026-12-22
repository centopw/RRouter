import { SettingRow } from "../../components/molecules/SettingRow";
import { Tile } from "../../components/molecules/Tile";
import { Toggle } from "../../components/ui";
import { fallbackPreview, type FreeModeState } from "../../lib/free-mode-model";

export function FallbackCard({
  state,
  busy,
  onToggleFallback,
}: {
  state: FreeModeState;
  busy: boolean;
  onToggleFallback: (enabled: boolean) => void;
}) {
  const preview = fallbackPreview(state);

  return (
    <Tile>
      <SettingRow
        label="Use free models when paid quota runs out"
        detail={<span role="status">{preview.summary}</span>}
      >
        <Toggle
          checked={state.fallback_on_quota}
          onChange={onToggleFallback}
          label="Use free models automatically when paid quota runs out"
          disabled={busy}
        />
      </SettingRow>
      <p className={preview.warning ? "mt-3 text-small text-warn-ink" : "mt-3 text-small text-muted"}>{preview.footnote}</p>
    </Tile>
  );
}
