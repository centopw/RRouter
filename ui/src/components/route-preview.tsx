import { useEffect, useMemo, useState } from "react";
import { useQueries } from "@tanstack/react-query";
import { WarningCircleIcon } from "@phosphor-icons/react";
import { cx } from "../lib/cx";
import { Select } from "./ui";
import { listingWarning, ListingWarning } from "../pages/combos/listing";
import {
  explainRoute,
  type ComboListing,
  type ExplainRouteResponse,
  type ExplainRouteStep,
} from "../lib/api";
import { usePresetIndex, usePresetLayout } from "../lib/queries";

export type RouteResult = {
  data?: ExplainRouteResponse;
  error?: unknown;
  loading: boolean;
};

export type RouteSummary = {
  ref: string;
  state: "pending" | "error" | "self" | "expanded" | "blocked";
  headline: string;
  details: string[];
};

function errorText(error: unknown): string {
  if (error instanceof Error && error.message.trim() !== "") return error.message;
  if (typeof error === "string" && error.trim() !== "") return error;
  return "Could not resolve this target.";
}

function modelList(models: string[]): string {
  const shown = models.slice(0, 3).join(" → ");
  return models.length > 3 ? `${shown} → +${models.length - 3} more` : shown;
}

export function describeStep(step: ExplainRouteStep): string {
  switch (step.kind) {
    case "combo": {
      const count = step.models.length;
      if (count === 0) return `Combo ${step.name} (${step.strategy}) has no models.`;
      return `Combo ${step.name} (${step.strategy}) tries ${count} ${count === 1 ? "model" : "models"}: ${modelList(step.models)}.`;
    }
    case "alias":
      return `Alias ${step.name} goes to ${step.target}.`;
    case "free_pool":
      if (step.models.length === 0) return `Free pool ${step.reference} has no enabled accounts.`;
      return `Free pool ${step.reference} offers ${step.models.length} ${step.models.length === 1 ? "model" : "models"}: ${modelList(step.models)}.`;
    case "fallback":
      return `Then ${step.from} falls back to ${step.to} (${step.reason}).`;
  }
}

export function summariseRoute(ref: string, result: RouteResult): RouteSummary {
  if (result.error !== undefined) {
    return { ref, state: "error", headline: "Cannot route", details: [errorText(result.error)] };
  }
  const data = result.data;
  if (!data) {
    return { ref, state: "pending", headline: "Resolving…", details: [] };
  }
  const steps = data.route.map(describeStep);
  const candidates = data.candidates;
  if (candidates.length === 0) {
    return {
      ref,
      state: "blocked",
      headline: "Cannot route",
      details: ["No active connection serves this target right now.", ...steps],
    };
  }
  const plain =
    steps.length === 0 &&
    candidates.every(
      (candidate) =>
        `${candidate.provider}/${candidate.model}` === ref && candidate.connection_id !== null,
    );
  if (plain) {
    return { ref, state: "self", headline: "Routes directly", details: [] };
  }
  if (steps.length === 0) {
    const first = candidates[0]!;
    return {
      ref,
      state: "expanded",
      headline: candidates.length === 1 ? "One account answers" : `${candidates.length} accounts can answer`,
      details: [`Resolves to ${first.provider}/${first.model}.`],
    };
  }
  return { ref, state: "expanded", headline: "Expands", details: steps };
}

export function previewOutcome(summaries: RouteSummary[]): string | null {
  const total = summaries.length;
  const blocked = summaries.filter(
    (summary) => summary.state === "blocked" || summary.state === "error",
  ).length;
  if (total === 0 || blocked === 0) return null;
  if (blocked === total) {
    return total === 1
      ? "This target cannot route, so the request fails."
      : `None of the ${total} targets can route, so the request fails.`;
  }
  const lastAnswer = summaries.reduce(
    (last, summary, index) =>
      summary.state === "blocked" || summary.state === "error" ? last : index,
    -1,
  );
  const trailing = summaries.some(
    (summary, index) =>
      (summary.state === "blocked" || summary.state === "error") && index > lastAnswer,
  );
  const head = `${blocked} of ${total} targets cannot route`;
  return trailing
    ? `${head}, so a request only fails if it gets that far.`
    : `${head}; the chain falls through to the next one that can.`;
}

export function previewTotals(summaries: RouteSummary[]): {
  allSelf: boolean;
  blocked: number;
  expanded: number;
} {
  return {
    allSelf: summaries.length > 0 && summaries.every((summary) => summary.state === "self"),
    blocked: summaries.filter((summary) => summary.state === "blocked" || summary.state === "error")
      .length,
    expanded: summaries.filter((summary) => summary.state === "expanded").length,
  };
}

const STATE_TONE: Record<RouteSummary["state"], string> = {
  pending: "text-muted",
  error: "text-[var(--color-neg-ink)]",
  blocked: "text-[var(--color-neg-ink)]",
  self: "text-muted",
  expanded: "text-accent-text",
};

export type RoutePreviewProps = {
  targets: string[];
  emptyMessage?: string;
  className?: string;
  flat?: boolean;
  listings?: ReadonlyMap<string, ComboListing>;
};

export function RoutePreview({
  targets,
  emptyMessage = "Add a target to see what happens to a request.",
  className,
  flat = false,
  listings,
}: RoutePreviewProps) {
  const presetIndex = usePresetIndex(true);
  const activePresetId = presetIndex.data?.active_id ?? presetIndex.data?.default_id ?? null;
  const activePreset = usePresetLayout(activePresetId, Boolean(activePresetId));
  const groups = useMemo(() => {
    const raw = activePreset.data?.layout.groups ?? [];
    return raw.filter((group) => group.name.trim() !== "" && group.visible !== false);
  }, [activePreset.data]);

  const [defaultGroup, setDefaultGroup] = useState("");

  useEffect(() => {
    if (defaultGroup !== "" && !groups.some((group) => group.name === defaultGroup)) {
      setDefaultGroup("");
    }
  }, [groups, defaultGroup]);

  const cleanTargets = useMemo(
    () => targets.map((item) => item.trim()).filter((item) => item !== ""),
    [targets],
  );

  const explanations = useQueries({
    queries: cleanTargets.map((target) => ({
      queryKey: ["route-explain", target, defaultGroup] as const,
      queryFn: () =>
        explainRoute({
          model: target,
          default_group: defaultGroup || undefined,
        }),
      retry: false,
      staleTime: 10_000,
    })),
  });

  const summaries = cleanTargets.map((target, index) =>
    summariseRoute(target, {
      data: explanations[index]?.data,
      error: explanations[index]?.error ?? undefined,
      loading: explanations[index]?.isLoading ?? false,
    }),
  );
  const totals = previewTotals(summaries);
  const outcome = previewOutcome(summaries);
  const expanded = summaries
    .map((summary, index) => ({ ...summary, position: index + 1 }))
    .filter(
      (summary) =>
        summary.state !== "self" || listingWarning(listings?.get(summary.ref) ?? null) !== null,
    );
  const direct = summaries.length - expanded.length;

  return (
    <section
      aria-label="What happens to a request"
      className={cx(
        "flex min-w-0 flex-col gap-3 p-5",
        flat ? null : "col-span-12 rounded-2xl bg-surface",
        className,
      )}
    >
      <div>
        <h2 className="text-body font-semibold">What happens to a request</h2>
        <p className="mt-0.5 text-small text-muted">
          Each target in turn: what it expands to, and whether it can answer now.
        </p>
      </div>

      {groups.length > 0 ? (
        <div className="flex items-center justify-between gap-3 rounded-xl bg-surface-2 px-3 py-2">
          <span className="shrink-0 text-small text-muted">Default group</span>
          <div className="min-w-0 max-w-[60%] flex-1">
            <Select
              ariaLabel="Default group"
              value={defaultGroup}
              onChange={setDefaultGroup}
              className="min-h-11"
            >
              <option value="">None (direct)</option>
              {groups.map((group) => (
                <option key={group.id} value={group.name}>
                  {group.name}
                </option>
              ))}
            </Select>
          </div>
        </div>
      ) : null}

      {cleanTargets.length === 0 ? (
        <p className="rounded-xl bg-surface-2 px-3 py-6 text-center text-small text-muted">
          {emptyMessage}
        </p>
      ) : expanded.length === 0 ? (
        <p className="rounded-xl bg-surface-2 px-3 py-2.5 text-small text-muted">
          {cleanTargets.length === 1
            ? "This target routes straight to its own upstream model — nothing to expand."
            : "Every target routes straight to its own upstream model — nothing to expand."}
        </p>
      ) : (
        <ol className="flex flex-col gap-1.5">
          {expanded.map((summary) => (
            <li key={`${summary.ref}-${summary.position}`} className="rounded-xl bg-surface-2 px-3 py-2">
              <div className="flex items-baseline justify-between gap-2">
                <span className="flex min-w-0 items-baseline gap-2">
                  <span className="shrink-0 text-small tabular-nums text-muted">
                    {summary.position}
                  </span>
                  <span className="min-w-0 truncate font-mono text-small text-fg" title={summary.ref}>
                    {summary.ref}
                  </span>
                  <ListingWarning listing={listings?.get(summary.ref) ?? null} />
                </span>
                <span
                  className={cx(
                    "inline-flex shrink-0 items-center gap-1 text-small font-medium",
                    STATE_TONE[summary.state],
                  )}
                >
                  {summary.state === "error" || summary.state === "blocked" ? (
                    <WarningCircleIcon size={13} aria-hidden />
                  ) : null}
                  {summary.headline}
                </span>
              </div>
              {summary.details.map((line, lineIndex) => (
                <p key={lineIndex} className="mt-1 text-small text-muted">
                  {line}
                </p>
              ))}
            </li>
          ))}
        </ol>
      )}

      {!totals.allSelf && cleanTargets.length > 0 ? (
        direct > 0 ? (
          <p className="text-small text-muted">
            {direct === 1
              ? "1 other target routes straight to its own upstream."
              : `${direct} other targets route straight to their own upstream.`}
          </p>
        ) : null
      ) : null}

      {outcome !== null ? <p className="text-small text-muted">{outcome}</p> : null}
    </section>
  );
}
