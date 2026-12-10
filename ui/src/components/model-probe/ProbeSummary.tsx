import { Badge, Inline, Text, cx } from "../ui";
import { compact, when } from "../../lib/format";
import type { ProbeRun } from "../../lib/api";
import { FIELD_LABELS, formatFact, runCounts } from "./helpers";

const CAP_FIELDS = ["vision", "tools", "reasoning", "structured"] as const;
const FACT_FIELDS = ["context", "max_output"] as const;

export function ProbeSummary({ run, className }: { run: ProbeRun | null | undefined; className?: string }) {
  if (!run) return null;
  const detected = run.detected;
  const counts = runCounts(run.results);
  const title = [
    `probed ${when(run.created_at)}`,
    `${counts.pass} passed, ${counts.fail} failed, ${counts.error} errored, ${counts.skipped} skipped`,
    ...FACT_FIELDS.filter((field) => detected?.[field] != null).map(
      (field) => `${FIELD_LABELS[field]}: ${formatFact(field, detected?.[field])}`,
    ),
  ].join("\n");

  return (
    <Inline wrap gap="xs" align="center" className={cx("min-w-0", className)}>
      <Badge tone={run.status === "failed" ? "neg" : run.status === "running" ? "info" : "neutral"} title={title}>
        {run.status === "running" ? "probing…" : run.status === "failed" ? "probe failed" : "probed"}
      </Badge>
      {detected?.context != null ? (
        <Badge title="context window the model accepted">{compact(detected.context)} ctx</Badge>
      ) : null}
      {detected?.max_output != null ? (
        <Badge title="output tokens before the model stopped">{compact(detected.max_output)} out</Badge>
      ) : null}
      {CAP_FIELDS.filter((field) => detected?.[field] === true).map((field) => (
        <Badge key={field} tone="pos" title={`${FIELD_LABELS[field]}: detected as supported`}>
          {FIELD_LABELS[field]}
        </Badge>
      ))}
      {counts.fail + counts.error > 0 ? (
        <Badge tone="warn" title={`${counts.fail} failed, ${counts.error} errored`}>
          {counts.fail + counts.error} failing
        </Badge>
      ) : null}
    </Inline>
  );
}

export function ProbeSummaryEmpty() {
  return <Text variant="caption" tone="faint">not probed</Text>;
}
