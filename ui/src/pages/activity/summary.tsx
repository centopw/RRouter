import { ArrowsLeftRight, Clock, Coins, WarningCircle } from "@phosphor-icons/react";
import { KpiTile } from "../../components/molecules/KpiTile";
import type { RangeId } from "../../lib/activity";
import type { UsageSummaryRow } from "../../lib/api";
import { compact, ms, pct } from "../../lib/format";

/** The summary covers the whole server-side window. The request log is capped at 200 rows. */
export function ActivitySummary({ rows, range }: { rows?: UsageSummaryRow[]; range: RangeId }) {
  let requests = 0;
  let failures = 0;
  let tokens = 0;
  let latency = 0;
  for (const row of rows ?? []) {
    requests += row.requests;
    failures += row.errors;
    tokens += row.input_tokens + row.output_tokens;
    latency += row.avg_latency_ms * row.requests;
  }

  return (
    <section aria-label={`Activity totals for ${range}`} aria-busy={!rows} className="grid grid-cols-2 gap-2 lg:grid-cols-4 lg:gap-3">
      <KpiTile label="Requests" value={rows ? compact(requests) : "—"} detail={`Last ${range}`} icon={<ArrowsLeftRight />} />
      <KpiTile label="Failures" value={rows ? compact(failures) : "—"} tone={failures ? "neg" : "neutral"}
        detail={requests ? `${pct(100 * failures / requests)} of requests` : undefined} icon={<WarningCircle />} />
      <KpiTile label="Tokens" value={rows ? compact(tokens) : "—"} detail="Input and output" icon={<Coins />} />
      <KpiTile label="Avg. latency" value={ms(requests ? latency / requests : null)} detail="Per request" icon={<Clock />} />
    </section>
  );
}
