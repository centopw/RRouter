import { Tile } from "../molecules/Tile";
import { cx } from "../../lib/cx";
import type { UsageEvent } from "../../lib/api";
import { didFail, isMeasured, timeText, tokensPerSecondLabel } from "./panel-model";

type Timing = Pick<UsageEvent, "latency_ms" | "ttft_ms" | "upstream_ms" | "output_tokens" | "status" | "error">;

export function WhereTheTimeWent({ row }: { row: Timing }) {
  const failed = didFail(row);
  const measured = isMeasured(row);
  const generation = row.latency_ms - row.ttft_ms;
  const phased = measured && row.upstream_ms > 0 && row.upstream_ms <= row.ttft_ms;

  return (
    <Tile
      title="Where the time went"
      span="col-span-12"
      aside={measured ? `${timeText(row.latency_ms)} total` : undefined}
    >
      {measured ? (
        <LatencyBar
          latencyMs={row.latency_ms}
          upstreamMs={row.upstream_ms}
          ttftMs={row.ttft_ms}
          generation={generation}
          phased={phased}
          outputTokens={row.output_tokens}
        />
      ) : (
        <p className="max-w-[70ch] text-body text-muted">
          {failed
            ? "It failed before a first token arrived, so its time cannot be split."
            : "First-token timing was not recorded for this request, so its time cannot be split."}
        </p>
      )}
    </Tile>
  );
}

function LatencyBar({
  latencyMs,
  upstreamMs,
  ttftMs,
  generation,
  phased,
  outputTokens,
}: {
  latencyMs: number;
  upstreamMs: number;
  ttftMs: number;
  generation: number;
  phased: boolean;
  outputTokens: number;
}) {
  const all = phased
    ? [
        { id: "connect", label: "Connecting", value: upstreamMs, color: "bg-accent" },
        { id: "first-token", label: "Waiting for the first token", value: ttftMs - upstreamMs, color: "bg-fg" },
        { id: "generation", label: "Generating", value: generation, color: "bg-pos-fill" },
      ]
    : [
        { id: "first-token", label: "Waiting for the first token", value: ttftMs, color: "bg-accent" },
        { id: "generation", label: "Generating", value: generation, color: "bg-pos-fill" },
      ];
  const segments = all.filter((segment) => segment.value > 0);

  return (
    <div className="flex flex-col gap-4">
      <div aria-hidden className="flex h-3 w-full gap-0.5 overflow-hidden rounded-full bg-surface-3">
        {segments.map((segment) => (
          <div
            key={segment.id}
            className={cx("h-full", segment.color)}
            style={{ width: `${Math.max(0, (segment.value / latencyMs) * 100)}%` }}
            title={`${segment.label}: ${timeText(segment.value)}`}
          />
        ))}
      </div>

      <div className="flex flex-col gap-2">
        {segments.map((segment) => {
          const share = latencyMs > 0 ? (segment.value / latencyMs) * 100 : 0;
          const rate =
            segment.id === "generation" ? tokensPerSecondLabel(outputTokens, segment.value) : null;
          return (
            <div key={segment.id} className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2.5">
                <span aria-hidden className={cx("size-2.5 shrink-0 rounded-full", segment.color)} />
                <span className="text-body font-medium">{segment.label}</span>
              </div>
              <div className="flex flex-wrap items-center gap-3 text-small tabular-nums">
                <span className="text-muted">
                  {share.toFixed(1)}%{rate ? ` · ${rate}` : ""}
                </span>
                <span
                  className={cx(
                    "font-semibold",
                    segment.id === "generation" ? "text-pos-ink" : "text-fg",
                  )}
                >
                  {timeText(segment.value)}
                </span>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
