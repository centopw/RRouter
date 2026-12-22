import type { ReactNode } from "react";
import { Code } from "@phosphor-icons/react";
import { SplitBar } from "../../components/charts";
import { EffortPicker } from "../../components/effort-picker";
import { ModelSelect } from "../../components/model-select";
import { Tile } from "../../components/molecules/Tile";
import { ProviderLogo } from "../../components/provider-icon";
import { Button, CopyChip, Segmented, Toggle, useCopy } from "../../components/ui";
import { ms } from "../../lib/format";
import { DIALECTS, ENDPOINTS, MAX_OUTPUT_TOKENS, type Dialect } from "./request";
import type { Turn } from "./turn-card";

export function ModelTile({ provider, model, onModelChange, hint, levels, effort, onEffortChange, mandatory }: {
  provider: string;
  model: string;
  onModelChange: (model: string) => void;
  hint?: string;
  levels: string[];
  effort: string;
  onEffortChange: (effort: string) => void;
  mandatory: boolean;
}) {
  return (
    <Tile title="Model" className="shrink-0">
      <div className="flex min-w-0 items-center gap-3">
        <ProviderLogo provider={provider} size={42} />
        <div className="min-w-0 flex-1">
          <ModelSelect value={model} onChange={onModelChange} ariaLabel="Model" className="w-full" />
        </div>
      </div>
      {hint ? <p className="mt-2 text-small text-muted">{hint}</p> : null}
      {levels.length > 0 ? (
        <div className="mt-4">
          <EffortPicker levels={levels} value={effort} onChange={onEffortChange} mandatory={mandatory} />
        </div>
      ) : null}
    </Tile>
  );
}

export function LastReplyTile({ turn }: { turn: Turn }) {
  const total = turn.latency ?? 0;
  const first = turn.ttft ?? total;
  const writing = Math.max(0, total - first);
  const speed = turn.completionTokens && writing > 0 ? Math.round(turn.completionTokens / (writing / 1000)) : null;
  return (
    <Tile title="Last reply" aside={speed ? `${speed.toLocaleString()} tokens a second` : undefined} className="shrink-0">
      <p className="text-kpi font-bold max-sm:text-[34px]">{ms(total)}</p>
      <SplitBar
        parts={[
          { label: "Wait for first token, ms", value: Math.round(first), color: "var(--tile-violet)" },
          { label: "Writing, ms", value: Math.round(writing), color: "var(--color-pos-fill)" },
        ]}
      />
      {turn.promptTokens !== null || turn.completionTokens !== null ? (
        <p className="mt-3 text-small text-muted">
          {(turn.promptTokens ?? 0).toLocaleString()} tokens in, {(turn.completionTokens ?? 0).toLocaleString()} out
        </p>
      ) : null}
    </Tile>
  );
}

export type Sampling = { on: boolean; value: string };

export function RequestTile({
  dialect, onDialectChange, temperature, onTemperatureChange, temperatureMax, temperatureHint, topP, onTopPChange,
  samplingSupported, maxTokens, onMaxTokensChange, stream, onStreamChange, apiKey, curl,
}: {
  dialect: Dialect;
  onDialectChange: (dialect: Dialect) => void;
  temperature: Sampling;
  onTemperatureChange: (next: Sampling) => void;
  temperatureMax: number;
  temperatureHint?: string;
  topP: Sampling;
  onTopPChange: (next: Sampling) => void;
  samplingSupported: boolean;
  maxTokens: number;
  onMaxTokensChange: (next: number) => void;
  stream: boolean;
  onStreamChange: (next: boolean) => void;
  apiKey: string;
  curl: string;
}) {
  const [copied, copy] = useCopy();
  return (
    <Tile title="Request" aside={<code className="font-mono">{ENDPOINTS[dialect]}</code>} className="shrink-0">
      <div className="flex flex-col gap-3">
        <Row label="API format">
          <Segmented options={DIALECTS} value={dialect} onChange={onDialectChange} ariaLabel="API format" />
        </Row>
        <SamplingRow
          label="Temperature"
          setting={temperature}
          onChange={onTemperatureChange}
          max={temperatureMax}
          disabled={!samplingSupported}
          hint={temperatureHint}
        />
        <SamplingRow label="Top P" setting={topP} onChange={onTopPChange} max={1} disabled={!samplingSupported} />
        <div>
          <Row label="Longest reply">
            <span className="num text-body font-semibold">{maxTokens.toLocaleString()} tokens</span>
          </Row>
          <Slider
            label="Longest reply in tokens"
            min={256}
            max={MAX_OUTPUT_TOKENS}
            step={256}
            value={maxTokens}
            onChange={(value) => onMaxTokensChange(Number(value))}
          />
        </div>
        <Row label="Stream the reply">
          <Toggle checked={stream} onChange={onStreamChange} label="Stream the reply" />
        </Row>
      </div>
      <div className="mt-4 flex min-w-0 flex-wrap items-center gap-2">
        <Button variant="secondary" onClick={() => copy(curl)}>
          <Code size={16} aria-hidden />
          {copied !== null ? "Copied" : "Copy as cURL"}
        </Button>
        {apiKey ? <CopyChip value={apiKey} label="playground key" className="min-w-0 flex-1" /> : null}
      </div>
    </Tile>
  );
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-9 items-center justify-between gap-3">
      <span className="text-body text-fg">{label}</span>
      {children}
    </div>
  );
}

function Slider({ label, onChange, ...range }: {
  label: string;
  min: number;
  max: number;
  step: number;
  value: number | string;
  onChange: (value: string) => void;
}) {
  return (
    <input
      {...range}
      type="range"
      aria-label={label}
      onChange={(event) => onChange(event.target.value)}
      className="mt-1 w-full accent-[var(--color-accent)]"
    />
  );
}

function SamplingRow({ label, setting, onChange, max, disabled, hint }: {
  label: string;
  setting: Sampling;
  onChange: (next: Sampling) => void;
  max: number;
  disabled: boolean;
  hint?: string;
}) {
  const active = setting.on && !disabled;
  return (
    <div>
      <Row label={label}>
        <span className="flex items-center gap-3">
          <span className={active ? "num text-body font-semibold" : "text-small text-muted"}>
            {active ? Number.parseFloat(setting.value).toFixed(2) : disabled ? "Not available" : "Model default"}
          </span>
          <Toggle checked={active} onChange={(on) => onChange({ ...setting, on })} label={`Set ${label.toLowerCase()}`} disabled={disabled} />
        </span>
      </Row>
      {active ? (
        <Slider label={label} min={0} max={max} step={0.05} value={setting.value} onChange={(value) => onChange({ ...setting, value })} />
      ) : null}
      {disabled && hint ? <p className="text-small text-muted">{hint}</p> : null}
    </div>
  );
}
